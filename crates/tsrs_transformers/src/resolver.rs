use crate::*;

pub type ReferenceResolverRef<'db> = ScopedReferenceResolverRef<'db, 'db>;

pub type Resolver<'db> = ScopedResolver<'db, 'db>;

/// Go `printer.EmitResolver` as the declaration transformer sees it: the checker's `*EmitResolver` behind the
/// interface.
///
/// Rust methods on `tsrs_checker::EmitResolver` take the checker (`&self, c: &mut Checker`); this handle
/// supplies it from a `CheckerSlot` that the caller of the transform lends the file's checker to
/// (`r.checker_slot().lend_for_emit(c, || tx.transform_source_file(file))`, see `tsrs_compiler` `get_declaration_diagnostics`).
///
/// The Go exported methods that take `checkerMu` are the methods here without a checker argument: each
/// borrows the checker with `slot.with` for the duration of the call, just as Go holds the lock. The Go
/// methods that must be called with the lock already held (`...Unsafe`, `IsSymbolAccessible`,
/// `GetPropertiesOfContainerFunction`, used by the symbol tracker from inside node-builder calls) take `c`
/// explicitly. `lock(|c| ..)` is the same borrow for code that calls a non-locking method outside a
/// node-builder call.
#[derive(Clone)]
pub struct ScopedResolver<'db, 'cx> {
    pub r: Rc<EmitResolver<'db, 'cx>>,
}

impl<'db: 'cx, 'cx> ScopedResolver<'db, 'cx> {
    pub fn new(r: Rc<EmitResolver<'db, 'cx>>) -> ScopedResolver<'db, 'cx> {
        Self { r }
    }

    /// Borrows the lent checker (Go: `checkerMu.Lock()` around the call).
    pub fn lock<R>(&self, f: impl FnOnce(&mut Checker<'db, 'cx>) -> R) -> R {
        self.r.checker_slot().with(|c| f(c))
    }

    // Locking methods (Go exported methods that take `checkerMu`).

    pub fn is_declaration_visible(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_declaration_visible_exported(c, node))
    }

    pub fn is_entity_name_visible(
        &self,
        entity_name: P<'db, Node<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
    ) -> SymbolAccessibilityResult<'db> {
        self.lock(|c| self.r.is_entity_name_visible_exported(c, entity_name, enclosing_declaration))
    }

    pub fn is_late_bound(&self, node: Option<P<'db, Node<'db>>>) -> bool {
        self.lock(|c| self.r.is_late_bound(c, node))
    }

    pub fn is_implementation_of_overload(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_implementation_of_overload(c, node))
    }

    /// tsrs-only: whether a text of all that others see has the implementation `node` of a function with overloads.
    pub fn shows_implementation(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| tsrs_checker::shapetext::shows_implementation(c, node))
    }

    pub fn is_definitely_reference_to_global_symbol_object(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_definitely_reference_to_global_symbol_object(c, node))
    }

    pub fn precalculate_declaration_emit_visibility(&self, file: P<'db, SourceFile<'db>>) {
        self.lock(|c| self.r.precalculate_declaration_emit_visibility(c, file));
    }

    pub fn is_import_required_by_augmentation(&self, decl: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_import_required_by_augmentation(c, decl))
    }

    pub fn is_literal_const_declaration(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_literal_const_declaration(c, node))
    }

    pub fn is_expando_function_declaration(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_expando_function_declaration(c, node))
    }

    pub fn is_optional_parameter(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_optional_parameter_exported(c, node))
    }

    pub fn requires_adding_implicit_undefined(
        &self,
        declaration: P<'db, Node<'db>>,
        symbol: Option<P<'db, Symbol<'db>>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
    ) -> bool {
        self.lock(|c| {
            self.r.requires_adding_implicit_undefined_exported(
                c,
                declaration,
                symbol,
                enclosing_declaration,
            )
        })
    }

    pub fn get_enum_member_value(
        &self,
        node: P<'db, Node<'db>>,
    ) -> checker::evaluator::Result<'db> {
        self.lock(|c| self.r.get_enum_member_value(c, node))
    }

    pub fn get_referenced_value_declaration(
        &self,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| self.r.get_referenced_value_declaration(c, node))
    }

    pub fn get_referenced_member_value_declaration(
        &self,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| self.r.get_referenced_member_value_declaration(c, node))
    }

    pub fn get_element_access_expression_name(&self, expression: P<'db, Node<'db>>) -> String {
        self.lock(|c| self.r.get_element_access_expression_name(c, expression))
    }

    pub fn is_name_resolvable(&self, location: Option<P<'db, Node<'db>>>, name: &str) -> bool {
        self.lock(|c| self.r.is_name_resolvable(c, location, name))
    }

    pub fn is_this_property_assignment_declaration_redundant(
        &self,
        node: Option<P<'db, Node<'db>>>,
    ) -> bool {
        self.lock(|c| self.r.is_this_property_assignment_declaration_redundant(c, node))
    }

    pub fn get_effective_declaration_flags(
        &self,
        node: P<'db, Node<'db>>,
        flags: ModifierFlags,
    ) -> ModifierFlags {
        self.lock(|c| self.r.get_effective_declaration_flags(c, node, flags))
    }

    pub fn create_return_type_of_signature_declaration(
        &self,
        signature_declaration: P<'db, Node<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        flags: nodebuilder::Flags,
        internal_flags: nodebuilder::InternalFlags,
        tracker: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| {
            self.r.create_return_type_of_signature_declaration(
                c,
                signature_declaration,
                enclosing_declaration,
                flags,
                internal_flags,
                tracker,
            )
        })
    }

    pub fn create_type_parameters_of_signature_declaration(
        &self,
        signature_declaration: P<'db, Node<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        flags: nodebuilder::Flags,
        internal_flags: nodebuilder::InternalFlags,
        tracker: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    ) -> Option<Vec<P<'db, Node<'db>>>> {
        self.lock(|c| {
            self.r.create_type_parameters_of_signature_declaration(
                c,
                signature_declaration,
                enclosing_declaration,
                flags,
                internal_flags,
                tracker,
            )
        })
    }

    pub fn create_type_of_declaration(
        &self,
        declaration: P<'db, Node<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        flags: nodebuilder::Flags,
        internal_flags: nodebuilder::InternalFlags,
        tracker: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| {
            self.r.create_type_of_declaration(
                c,
                declaration,
                enclosing_declaration,
                flags,
                internal_flags,
                tracker,
            )
        })
    }

    pub fn create_literal_const_value(
        &self,
        node: P<'db, Node<'db>>,
        tracker: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| self.r.create_literal_const_value(c, node, tracker))
    }

    pub fn create_type_of_expression(
        &self,
        expression: P<'db, Node<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        flags: nodebuilder::Flags,
        internal_flags: nodebuilder::InternalFlags,
        tracker: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| {
            self.r.create_type_of_expression(
                c,
                expression,
                enclosing_declaration,
                flags,
                internal_flags,
                tracker,
            )
        })
    }

    pub fn create_late_bound_index_signatures(
        &self,
        container: P<'db, Node<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        flags: nodebuilder::Flags,
        internal_flags: nodebuilder::InternalFlags,
        tracker: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    ) -> Vec<P<'db, Node<'db>>> {
        self.lock(|c| {
            self.r.create_late_bound_index_signatures(
                c,
                container,
                enclosing_declaration,
                flags,
                internal_flags,
                tracker,
            )
        })
    }

    pub fn try_js_type_node_to_type_node(
        &self,
        type_node: P<'db, Node<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        flags: nodebuilder::Flags,
        internal_flags: nodebuilder::InternalFlags,
        tracker: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| {
            self.r.try_js_type_node_to_type_node(
                c,
                type_node,
                enclosing_declaration,
                flags,
                internal_flags,
                tracker,
            )
        })
    }

    // The rest of Go's `printer.EmitResolver` (used by the script transformers).

    pub(crate) fn is_referenced_alias_declaration(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_referenced_alias_declaration(c, node))
    }

    pub(crate) fn is_value_alias_declaration(&self, node: P<'db, Node<'db>>) -> bool {
        self.lock(|c| self.r.is_value_alias_declaration(c, node))
    }

    pub(crate) fn is_top_level_value_import_equals_with_entity_name(
        &self,
        node: P<'db, Node<'db>>,
    ) -> bool {
        self.lock(|c| self.r.is_top_level_value_import_equals_with_entity_name(c, node))
    }

    pub(crate) fn mark_linked_references_recursively(&self, file: P<'db, SourceFile<'db>>) {
        self.lock(|c| self.r.mark_linked_references_recursively(c, Some(file)));
    }

    pub(crate) fn get_external_module_file_from_declaration(
        &self,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'db, SourceFile<'db>>> {
        self.lock(|c| self.r.get_external_module_file_from_declaration(c, node))
    }

    pub(crate) fn get_type_reference_serialization_kind(
        &self,
        name: P<'db, Node<'db>>,
        serial_scope: Option<P<'db, Node<'db>>>,
    ) -> checker::TypeReferenceSerializationKind {
        self.lock(|c| self.r.get_type_reference_serialization_kind(c, Some(name), serial_scope))
    }

    pub(crate) fn get_constant_value(
        &self,
        node: P<'db, Node<'db>>,
    ) -> Option<checker::LiteralValue<'db>> {
        self.lock(|c| self.r.get_constant_value(c, node))
    }

    pub(crate) fn get_jsx_factory_entity(
        &self,
        location: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| self.r.get_jsx_factory_entity(c, location))
    }

    pub(crate) fn get_jsx_fragment_factory_entity(
        &self,
        location: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| self.r.get_jsx_fragment_factory_entity(c, location))
    }

    pub(crate) fn set_referenced_import_declaration(
        &self,
        node: P<'db, Node<'db>>,
        ref_: P<'db, Node<'db>>,
    ) {
        self.lock(|c| self.r.set_referenced_import_declaration(c, node, ref_));
    }

    // binder.ReferenceResolver (embedded in Go's EmitResolver).

    pub(crate) fn get_referenced_export_container(
        &self,
        node: P<'db, Node<'db>>,
        prefix_locals: bool,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| self.r.get_referenced_export_container(c, node, prefix_locals))
    }

    fn get_referenced_import_declaration(
        &self,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.lock(|c| self.r.get_referenced_import_declaration(c, node))
    }

    fn get_referenced_value_declarations(&self, node: P<'db, Node<'db>>) -> Vec<P<'db, Node<'db>>> {
        self.lock(|c| self.r.get_referenced_value_declarations(c, node))
    }

    // Non-locking methods (called with the checker already borrowed, from symbol tracker callbacks).

    pub fn is_symbol_accessible(
        &self,
        c: &mut Checker<'db, 'cx>,
        symbol: P<'db, Symbol<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        meaning: SymbolFlags,
        should_compute_alias_to_mark_visible: bool,
    ) -> SymbolAccessibilityResult<'db> {
        self.r.is_symbol_accessible(
            c,
            Some(symbol),
            enclosing_declaration,
            meaning,
            should_compute_alias_to_mark_visible,
        )
    }

    pub fn get_referenced_value_declaration_unsafe(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.r.get_referenced_value_declaration_unsafe(c, node)
    }

    pub fn is_expando_function_declaration_unsafe(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
    ) -> bool {
        self.r.is_expando_function_declaration_unsafe(c, node)
    }

    pub fn requires_adding_implicit_undefined_unsafe(
        &self,
        c: &mut Checker<'db, 'cx>,
        declaration: P<'db, Node<'db>>,
        symbol: Option<P<'db, Symbol<'db>>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
    ) -> bool {
        self.r.requires_adding_implicit_undefined_unsafe(
            c,
            declaration,
            symbol,
            enclosing_declaration,
        )
    }

    pub fn get_properties_of_container_function(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: Option<P<'db, Node<'db>>>,
    ) -> Vec<P<'db, Symbol<'db>>> {
        self.r.get_properties_of_container_function(c, node)
    }
}

/// Go `binder.ReferenceResolver` as `getScriptTransformers` picks it: the emit resolver (which embeds the
/// interface), or a plain binder `ReferenceResolver` without hooks.
#[derive(Clone)]
pub enum ScopedReferenceResolverRef<'db, 'cx> {
    Emit(ScopedResolver<'db, 'cx>),
    Plain(Rc<tsrs_binder::ReferenceResolver<'db, ()>>),
}

impl<'db: 'cx, 'cx> ScopedReferenceResolverRef<'db, 'cx> {
    pub(crate) fn get_referenced_export_container(
        &self,
        db: tsrs_ast::Db<'db>,
        node: P<'db, Node<'db>>,
        prefix_locals: bool,
    ) -> Option<P<'db, Node<'db>>> {
        match self {
            ScopedReferenceResolverRef::Emit(r) => {
                r.get_referenced_export_container(node, prefix_locals)
            }
            ScopedReferenceResolverRef::Plain(r) => {
                r.get_referenced_export_container(db, &mut (), node, prefix_locals)
            }
        }
    }

    pub(crate) fn get_referenced_import_declaration(
        &self,
        db: tsrs_ast::Db<'db>,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        match self {
            ScopedReferenceResolverRef::Emit(r) => r.get_referenced_import_declaration(node),
            ScopedReferenceResolverRef::Plain(r) => {
                r.get_referenced_import_declaration(db, &mut (), node)
            }
        }
    }

    pub(crate) fn get_referenced_value_declaration(
        &self,
        db: tsrs_ast::Db<'db>,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        match self {
            ScopedReferenceResolverRef::Emit(r) => r.get_referenced_value_declaration(node),
            ScopedReferenceResolverRef::Plain(r) => {
                r.get_referenced_value_declaration(db, &mut (), node)
            }
        }
    }

    pub(crate) fn get_referenced_value_declarations(
        &self,
        db: tsrs_ast::Db<'db>,
        node: P<'db, Node<'db>>,
    ) -> Vec<P<'db, Node<'db>>> {
        match self {
            ScopedReferenceResolverRef::Emit(r) => r.get_referenced_value_declarations(node),
            ScopedReferenceResolverRef::Plain(r) => {
                r.get_referenced_value_declarations(db, &mut (), node)
            }
        }
    }
}
