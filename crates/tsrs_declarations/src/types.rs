#![expect(
    clippy::redundant_pub_crate,
    reason = "Only the public API is re-exported; implementation helpers remain crate-private."
)]

// Hand-ported data model of package `declarations` (types, interfaces and constants of transform.go, tracker.go,
// diagnostics.go and supplementalreferences.go). Function bodies live in the per-file modules.
//
// Conventions (see also docs/CHECKER.md "Node builder" for the checker side):
// - The transformer, tracker and shared state are owned by one worker. Visitor callbacks hold weak
//   references to the transformer so its last owner releases the entire graph.
// - The checker is reached through `Resolver` (tsrs_transformers/src/resolver.rs); only the symbol tracker's
//   `track_symbol` / `report_inference_fallback` receive it directly (they run inside node-builder calls, where Go
//   holds the lock).
// - Go func-typed fields become `Rc<dyn Fn>` (cloned to save/restore, as Go copies the func value).

use crate::*;

// transform.go:23
#[derive(Clone, Copy)]
pub struct ReferencedFilePair<'db> {
    pub(crate) file: P<'db, SourceFile<'db>>,
    pub(crate) ref_: P<'db, FileReference>,
}

// transform.go:28: Go `OutputPaths` interface (`DeclarationFilePath()`, `JsFilePath()`), implemented only by
// `outputpaths.OutputPaths`; Rust uses that type directly (tsrs_tsoptions::outputpaths::OutputPaths).

// transform.go:33
// Used to be passed in the TransformationContext, which is now just an EmitContext
pub trait DeclarationEmitHost<'db>: ModuleSpecifierGenerationHost<'db> {
    // GetCurrentDirectory() / UseCaseSensitiveFileNames() come from OutputPathsHost (via ModuleSpecifierGenerationHost).
    fn get_source_file_from_reference(
        &self,
        origin: P<'db, SourceFile<'db>>,
        ref_: P<'db, FileReference>,
    ) -> Option<P<'db, SourceFile<'db>>>;

    fn get_output_paths_for(
        &self,
        file: P<'db, SourceFile<'db>>,
        force_dts_paths: bool,
    ) -> OutputPaths;
    fn source_file_may_be_emitted(
        &self,
        file: P<'db, SourceFile<'db>>,
        force_dts_emit: bool,
    ) -> bool;
}

// transform.go:46
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ThisPropertyAssignmentKey<'db> {
    pub(crate) name: String,
    pub(crate) node: Option<P<'db, Node<'db>>>,
    pub(crate) is_static: bool,
    pub(crate) is_private: bool,
}

// The resolver and visitor can borrow a checker for less time than
// the transformed nodes live. The aliases preserve graph-wide callers.
pub type DeclarationTransformer<'db> = ScopedDeclarationTransformer<'db, 'db>;
pub type SymbolTrackerImpl<'db> = ScopedSymbolTrackerImpl<'db, 'db>;
pub type SymbolTrackerSharedState<'db> = ScopedSymbolTrackerSharedState<'db, 'db>;
pub type GetIsolatedDeclarationError<'db> = ScopedGetIsolatedDeclarationError<'db, 'db>;
pub type SupplementalReferencesTransformer<'db> = ScopedSupplementalReferencesTransformer<'db, 'db>;

// transform.go:63
pub struct ScopedDeclarationTransformer<'db, 'cx> {
    pub base: transformers::ScopedTransformer<'db, 'cx>, // Go embeds transformers.Transformer
    pub(crate) host: Rc<dyn DeclarationEmitHost<'db> + 'cx>,
    pub(crate) compiler_options: P<'db, CompilerOptions>,
    pub(crate) tracker: Rc<ScopedSymbolTrackerImpl<'db, 'cx>>,
    pub(crate) state: Rc<ScopedSymbolTrackerSharedState<'db, 'cx>>,
    pub(crate) resolver: transformers::ScopedResolver<'db, 'cx>,
    pub(crate) declaration_file_path: String,

    pub(crate) needs_declare: Cell<bool>,
    pub(crate) needs_scope_fix_marker: Cell<bool>,
    pub(crate) result_has_scope_marker: Cell<bool>,
    pub(crate) enclosing_declaration: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) result_has_external_module_indicator: Cell<bool>,
    pub(crate) suppress_new_diagnostic_contexts: Cell<bool>,
    pub(crate) witnessed_cjs_exports: RefCell<Set<String>>,
    /// Go `map[ast.NodeId]*ast.Node`: a present key with a nil value (`None`) means "deleted", which differs from a
    /// missing key.
    pub(crate) late_statement_replacement_map:
        RefCell<FxHashMap<NodeId, Option<P<'db, Node<'db>>>>>,
    pub(crate) expando_hosts: RefCell<FxHashMap<NodeId, Option<P<'db, Node<'db>>>>>, // store the result of transforming expando hosts so they can be inserted later if the host is actually referenced
    pub(crate) expando_members: RefCell<FxHashMap<NodeId, Vec<P<'db, Node<'db>>>>>, // store any found expando _members_ after transforming them so *if* the host is referenced, they can be emitted alongside it
    pub(crate) deferred_expando_assignments: RefCell<FxHashMap<NodeId, Vec<P<'db, Node<'db>>>>>, // expando assignments whose host wasn't visible when collected, processed if the host is late-marked visible
    pub(crate) seen_properties: RefCell<Set<ThisPropertyAssignmentKey<'db>>>,
    pub(crate) this_property_assignments_collected: RefCell<Vec<P<'db, Node<'db>>>>,
    pub(crate) raw_referenced_files: RefCell<Vec<ReferencedFilePair<'db>>>,
    pub(crate) raw_type_reference_directives: RefCell<Vec<P<'db, FileReference>>>,
    pub(crate) raw_lib_reference_directives: RefCell<Vec<P<'db, FileReference>>>,
    pub(crate) binding_name_visitor: OnceCell<ast::ScopedNodeVisitor<'db, 'cx>>,
    pub(crate) expression_visitor: OnceCell<ast::ScopedNodeVisitor<'db, 'cx>>,
    pub(crate) cjs_export_assignment_visitor: OnceCell<ast::ScopedNodeVisitor<'db, 'cx>>,
    pub(crate) export_stripping_visitor: OnceCell<ast::ScopedNodeVisitor<'db, 'cx>>,
    pub(crate) this_property_visitor: OnceCell<ast::ScopedNodeVisitor<'db, 'cx>>,

    pub(crate) cjs_export_assignment: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) cjs_export_members: RefCell<Vec<P<'db, Node<'db>>>>,
    pub(crate) cjs_export_assignment_name: Cell<Option<P<'db, Node<'db>>>>, // tracks the name node used for `export =` in CJS module.exports assignments
    pub(crate) declare_stripping_visitor: OnceCell<ast::ScopedNodeVisitor<'db, 'cx>>,
    pub(crate) in_class_expression_declaration: Cell<bool>, // true when serializing members of a class expression kept as a class declaration
    pub(crate) shape_text: Cell<bool>, // tsrs-only: `DeclarationTransformer::emit_shape_text`
}

impl<'db: 'cx, 'cx> ScopedDeclarationTransformer<'db, 'cx> {
    // Go's promoted `Transformer` methods and visitor fields. Visitors are handed out as copies (they are stateless).

    pub(crate) fn emit_context(&self) -> Rc<EmitContext<'db>> {
        self.base.emit_context()
    }

    pub(crate) fn visitor(&self) -> ast::ScopedNodeVisitor<'db, 'cx> {
        self.base.visitor()
    }

    pub(crate) fn factory(&self) -> &printer::NodeFactory<'db> {
        self.base.factory()
    }

    /// Go `tx.Visitor().Visit(node)`: calls the visit callback directly (no `SyntaxList` lifting); Go's
    /// `visit` returns nil for a nil node.
    pub(crate) fn visit_fn(&self, node: Option<P<'db, Node<'db>>>) -> Option<P<'db, Node<'db>>> {
        let node = node?;
        let mut v = self.visitor();
        let visit = v.visit.clone().unwrap();
        visit(&mut v, node)
    }

    pub(crate) fn binding_name_visitor(&self) -> ast::ScopedNodeVisitor<'db, 'cx> {
        self.binding_name_visitor.get().unwrap().clone()
    }

    pub(crate) fn expression_visitor(&self) -> ast::ScopedNodeVisitor<'db, 'cx> {
        self.expression_visitor.get().unwrap().clone()
    }

    pub(crate) fn cjs_export_assignment_visitor(&self) -> ast::ScopedNodeVisitor<'db, 'cx> {
        self.cjs_export_assignment_visitor.get().unwrap().clone()
    }

    pub(crate) fn export_stripping_visitor(&self) -> ast::ScopedNodeVisitor<'db, 'cx> {
        self.export_stripping_visitor.get().unwrap().clone()
    }

    pub(crate) fn this_property_visitor(&self) -> ast::ScopedNodeVisitor<'db, 'cx> {
        self.this_property_visitor.get().unwrap().clone()
    }

    pub(crate) fn declare_stripping_visitor(&self) -> ast::ScopedNodeVisitor<'db, 'cx> {
        self.declare_stripping_visitor.get().unwrap().clone()
    }
}

// transform.go:547
pub(crate) struct SavedDiagnosticContext<'db> {
    pub(crate) diagnostic_context: SymbolAccessibilityDiagnosticContext<'db>,
    pub(crate) error_name_node: Option<P<'db, Node<'db>>>,
    pub(crate) suppress_new_diagnostic_contexts: bool,
}

// transform.go:215
pub(crate) const DECLARATION_EMIT_NODE_BUILDER_FLAGS: nodebuilder::Flags =
    nodebuilder::Flags::MultilineObjectLiterals
        .union(nodebuilder::Flags::WriteClassExpressionAsTypeLiteral)
        .union(nodebuilder::Flags::UseTypeOfFunction)
        .union(nodebuilder::Flags::UseStructuralFallback)
        .union(nodebuilder::Flags::AllowEmptyTuple)
        .union(nodebuilder::Flags::GenerateNamesForShadowedTypeParams)
        .union(nodebuilder::Flags::NoTruncation);

// transform.go:223
pub(crate) const DECLARATION_EMIT_INTERNAL_NODE_BUILDER_FLAGS: nodebuilder::InternalFlags =
    nodebuilder::InternalFlags::AllowUnresolvedNames
        .union(nodebuilder::InternalFlags::RewriteModuleSpecifiers);

// tracker.go:12
pub struct ScopedSymbolTrackerImpl<'db, 'cx> {
    pub(crate) db: tsrs_ast::Db<'db>,
    pub(crate) resolver: transformers::ScopedResolver<'db, 'cx>,
    pub(crate) state: Rc<ScopedSymbolTrackerSharedState<'db, 'cx>>,
    pub(crate) fallback_stack: RefCell<Vec<Option<P<'db, Node<'db>>>>>,

    // For detecting class expression self-references during member serialization.
    // When set, TrackSymbol will record usage without reporting accessibility errors.
    pub(crate) watched_class_symbol: Cell<Option<P<'db, Symbol<'db>>>>,
    pub(crate) class_symbol_tracked: Cell<bool>,

    pub(crate) get_isolated_declaration_error: ScopedGetIsolatedDeclarationError<'db, 'cx>,
}

/// Go `func(node *ast.Node) *ast.Diagnostic` built by `createGetIsolatedDeclarationErrors`; it runs inside
/// node-builder calls (from `ReportInferenceFallback`), so it receives the checker.
pub type ScopedGetIsolatedDeclarationError<'db, 'cx> =
    Rc<dyn Fn(&mut Checker<'db, 'cx>, P<'db, Node<'db>>) -> P<'db, Diagnostic<'db>> + 'cx>;

// tracker.go:229
pub struct ScopedSymbolTrackerSharedState<'db, 'cx> {
    pub(crate) late_marked_statements: RefCell<Vec<P<'db, Node<'db>>>>,
    pub(crate) diagnostics: RefCell<Vec<P<'db, Diagnostic<'db>>>>,
    pub(crate) diagnostic_context: RefCell<SymbolAccessibilityDiagnosticContext<'db>>,
    pub(crate) error_name_node: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) isolated_declarations: bool,
    pub(crate) strip_internal: bool,
    pub(crate) current_source_file: Cell<Option<P<'db, SourceFile<'db>>>>,
    pub(crate) resolver: transformers::ScopedResolver<'db, 'cx>,
}

// diagnostics.go:10
pub type GetSymbolAccessibilityDiagnostic<'db> = Rc<
    dyn Fn(&SymbolAccessibilityResult<'db>) -> Option<P<'db, SymbolAccessibilityDiagnostic<'db>>>
        + 'db,
>;

// diagnostics.go:12
pub struct SymbolAccessibilityDiagnostic<'db> {
    pub(crate) error_node: Option<P<'db, Node<'db>>>,
    pub(crate) diagnostic_message: &'static Message,
    pub(crate) type_name: Option<P<'db, Node<'db>>>,
}

// diagnostics.go:738
// symbolAccessibilityDiagnosticContext describes how to produce a symbol accessibility diagnostic
// for the declaration currently being emitted. Diagnostics are rarely reported, so for the common
// node-based contexts the selector closure is only created once a diagnostic is actually needed.
#[derive(Clone, Default)]
pub(crate) struct SymbolAccessibilityDiagnosticContext<'db> {
    pub(crate) node: Option<P<'db, Node<'db>>>,
    pub(crate) for_node_name: bool,
    pub(crate) custom: Option<GetSymbolAccessibilityDiagnostic<'db>>,
}

// supplementalreferences.go:12
// SupplementalReferencesTransformer adds triple-slash path references from a content mapper's
// canonical declaration output to the declaration files emitted for its supplemental files.
// This ensures that consumers loading the canonical declaration also include the supplemental types.
pub struct ScopedSupplementalReferencesTransformer<'db, 'cx> {
    pub(crate) host: Rc<dyn DeclarationEmitHost<'db> + 'cx>,
    pub(crate) supplemental_files: Vec<P<'db, SourceFile<'db>>>,
    pub(crate) declaration_file_path: String,
    pub(crate) force_declaration_paths: bool,
}

// Go: `*SymbolTrackerImpl` implements `nodebuilder.SymbolTracker` (checker.SymbolTracker); the methods are in
// tracker.rs.
impl<'db: 'cx, 'cx> SymbolTracker<'db, 'cx> for ScopedSymbolTrackerImpl<'db, 'cx> {
    fn track_symbol(
        &self,
        c: &mut Checker<'db, 'cx>,
        symbol: P<'db, Symbol<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        meaning: SymbolFlags,
    ) -> bool {
        ScopedSymbolTrackerImpl::track_symbol(self, c, symbol, enclosing_declaration, meaning)
    }
    fn report_inaccessible_this_error(&self) {
        ScopedSymbolTrackerImpl::report_inaccessible_this_error(self, self.db);
    }
    fn report_private_in_base_of_class_expression(&self, property_name: &str) {
        ScopedSymbolTrackerImpl::report_private_in_base_of_class_expression(
            self,
            self.db,
            property_name,
        );
    }
    fn report_inaccessible_unique_symbol_error(&self) {
        ScopedSymbolTrackerImpl::report_inaccessible_unique_symbol_error(self, self.db);
    }
    fn report_cyclic_structure_error(&self) {
        ScopedSymbolTrackerImpl::report_cyclic_structure_error(self, self.db);
    }
    fn report_likely_unsafe_import_required_error(&self, specifier: &str, symbol_name: &str) {
        ScopedSymbolTrackerImpl::report_likely_unsafe_import_required_error(
            self,
            self.db,
            specifier,
            symbol_name,
        );
    }
    fn report_truncation_error(&self) {
        ScopedSymbolTrackerImpl::report_truncation_error(self, self.db);
    }
    fn report_nonlocal_augmentation(
        &self,
        containing_file: P<'db, SourceFile<'db>>,
        parent_symbol: P<'db, Symbol<'db>>,
        augmenting_symbol: P<'db, Symbol<'db>>,
    ) {
        ScopedSymbolTrackerImpl::report_nonlocal_augmentation(
            self,
            containing_file,
            parent_symbol,
            augmenting_symbol,
        );
    }
    fn report_non_serializable_property(&self, property_name: &str) {
        ScopedSymbolTrackerImpl::report_non_serializable_property(self, self.db, property_name);
    }
    fn report_inference_fallback(&self, c: &mut Checker<'db, 'cx>, node: P<'db, Node<'db>>) {
        ScopedSymbolTrackerImpl::report_inference_fallback(self, c, node);
    }
    fn push_error_fallback_node(&self, node: Option<P<'db, Node<'db>>>) {
        ScopedSymbolTrackerImpl::push_error_fallback_node(self, node);
    }
    fn pop_error_fallback_node(&self) {
        ScopedSymbolTrackerImpl::pop_error_fallback_node(self);
    }
}
