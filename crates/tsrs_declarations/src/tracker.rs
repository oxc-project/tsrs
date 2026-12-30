use crate::*;

// Non-function declarations in tracker.go (hand-ported in types.rs):
//   type SymbolTrackerImpl (tracker.go:12)
//   type SymbolTrackerSharedState (tracker.go:239)

impl<'db: 'cx, 'cx> ScopedSymbolTrackerImpl<'db, 'cx> {
    // tracker.go:27
    // PopErrorFallbackNode implements checker.SymbolTracker.
    pub(crate) fn pop_error_fallback_node(&self) {
        let mut fallback_stack = self.fallback_stack.borrow_mut();
        let len = fallback_stack.len();
        fallback_stack.truncate(len - 1);
    }

    // tracker.go:32
    // PushErrorFallbackNode implements checker.SymbolTracker.
    pub(crate) fn push_error_fallback_node(&self, node: Option<P<'db, Node<'db>>>) {
        self.fallback_stack.borrow_mut().push(node);
    }

    // tracker.go:37
    // ReportCyclicStructureError implements checker.SymbolTracker.
    pub(crate) fn report_cyclic_structure_error(&self, db: tsrs_ast::Db<'db>) {
        let location = self.error_location();
        if let Some(location) = location {
            self.state.add_diagnostic(create_diagnostic_for_node(db, location, &diagnostics::THE_INFERRED_TYPE_OF_0_REFERENCES_A_TYPE_WITH_A_CYCLIC_STRUCTURE_WHICH_CANNOT_BE_TRIVIALLY_SERIALIZED_A_TYPE_ANNOTATION_IS_NECESSARY, &[&self.error_declaration_name_with_fallback()]));
        }
    }

    // tracker.go:45
    // ReportInaccessibleThisError implements checker.SymbolTracker.
    pub(crate) fn report_inaccessible_this_error(&self, db: tsrs_ast::Db<'db>) {
        let location = self.error_location();
        if let Some(location) = location {
            self.state.add_diagnostic(create_diagnostic_for_node(db, location, &diagnostics::THE_INFERRED_TYPE_OF_0_REFERENCES_AN_INACCESSIBLE_1_TYPE_A_TYPE_ANNOTATION_IS_NECESSARY, &[&self.error_declaration_name_with_fallback(), &"this"]));
        }
    }

    // tracker.go:53
    // ReportInaccessibleUniqueSymbolError implements checker.SymbolTracker.
    pub(crate) fn report_inaccessible_unique_symbol_error(&self, db: tsrs_ast::Db<'db>) {
        let location = self.error_location();
        if let Some(location) = location {
            self.state.add_diagnostic(create_diagnostic_for_node(db, location, &diagnostics::THE_INFERRED_TYPE_OF_0_REFERENCES_AN_INACCESSIBLE_1_TYPE_A_TYPE_ANNOTATION_IS_NECESSARY, &[&self.error_declaration_name_with_fallback(), &"unique symbol"]));
        }
    }

    // tracker.go:60
    fn is_bound_expando(&self, c: &mut Checker<'db, 'cx>, node: P<'db, Node<'db>>) -> bool {
        if !(ast::is_expando_property_declaration(node)
            && ast::is_property_access_expression(node.as_binary_expression().left))
        {
            return false;
        }
        // Match transformExpandoAssignment: only an assignment rooted at an identifier (`f.x = ...`) can bind an expando
        // property; `this.x = ...`, `super.x = ...`, `f().x = ...` and the like have no referenced declaration.
        let ns = ast::get_leftmost_access_expression(node.as_binary_expression().left);
        if !ast::is_identifier(ns) {
            return false;
        }
        let Some(ref_) = self.resolver.get_referenced_value_declaration_unsafe(c, ns) else {
            return false;
        };
        self.resolver.is_expando_function_declaration_unsafe(c, ref_)
    }

    // tracker.go:77
    fn is_child_of_bound_expando(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
    ) -> bool {
        ast::find_ancestor_or_quit(node, |n| {
            if ast::is_source_file(n) || ast::is_block(n) {
                return FindAncestorResult::Quit;
            }
            ast::to_find_ancestor_result(self.is_bound_expando(c, n))
        })
        .is_some()
    }

    // tracker.go:87
    // ReportInferenceFallback implements checker.SymbolTracker.
    pub(crate) fn report_inference_fallback(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
    ) {
        if !self.state.isolated_declarations {
            return;
        }
        if ast::get_source_file_of_node(node) != self.state.current_source_file.get() {
            return; // Nested error on a declaration in another file - ignore, will be reemitted if file is in the output file set
        }
        if self.state.resolver.is_expando_function_declaration_unsafe(c, node) {
            // within a node builder call that should already lock the checker, use the unsafe call
            self.state.report_expando_function_errors(c, node);
        }
        if !self.is_child_of_bound_expando(c, node) {
            // expando props get an error when their host is visited by the above, this prevents a follow-on error on a non-inferrable expression
            self.state.add_diagnostic((self.get_isolated_declaration_error)(c, node));
        }
    }

    // tracker.go:103
    // ReportLikelyUnsafeImportRequiredError implements checker.SymbolTracker.
    pub(crate) fn report_likely_unsafe_import_required_error(
        &self,
        db: tsrs_ast::Db<'db>,
        specifier: &str,
        symbol_name: &str,
    ) {
        let location = self.error_location();
        if let Some(location) = location {
            if symbol_name.is_empty() {
                self.state.add_diagnostic(create_diagnostic_for_node(db, location, &diagnostics::THE_INFERRED_TYPE_OF_0_CANNOT_BE_NAMED_WITHOUT_A_REFERENCE_TO_1_THIS_IS_LIKELY_NOT_PORTABLE_A_TYPE_ANNOTATION_IS_NECESSARY, &[&self.error_declaration_name_with_fallback(), &specifier]));
            } else {
                self.state.add_diagnostic(create_diagnostic_for_node(db, location, &diagnostics::THE_INFERRED_TYPE_OF_0_CANNOT_BE_NAMED_WITHOUT_A_REFERENCE_TO_2_FROM_1_THIS_IS_LIKELY_NOT_PORTABLE_A_TYPE_ANNOTATION_IS_NECESSARY, &[&self.error_declaration_name_with_fallback(), &specifier, &symbol_name]));
            }
        }
    }

    // tracker.go:115
    // ReportNonSerializableProperty implements checker.SymbolTracker.
    pub(crate) fn report_non_serializable_property(
        &self,
        db: tsrs_ast::Db<'db>,
        property_name: &str,
    ) {
        let location = self.error_location();
        if let Some(location) = location {
            self.state.add_diagnostic(create_diagnostic_for_node(db, location, &diagnostics::THE_TYPE_OF_THIS_NODE_CANNOT_BE_SERIALIZED_BECAUSE_ITS_PROPERTY_0_CANNOT_BE_SERIALIZED, &[&property_name]));
        }
    }

    // tracker.go:123
    // ReportNonlocalAugmentation implements checker.SymbolTracker.
    pub(crate) fn report_nonlocal_augmentation(
        &self,
        containing_file: P<'db, SourceFile<'db>>,
        parent_symbol: P<'db, Symbol<'db>>,
        augmenting_symbol: P<'db, Symbol<'db>>,
    ) {
        let primary_declaration = parent_symbol
            .declarations()
            .iter()
            .copied()
            .find(|&d| ast::get_source_file_of_node(d) == Some(containing_file));
        let augmenting_declarations: Vec<P<'db, Node<'db>>> = augmenting_symbol
            .declarations()
            .iter()
            .copied()
            .filter(|&d| ast::get_source_file_of_node(d) != Some(containing_file))
            .collect();
        if let Some(primary_declaration) = primary_declaration
            && !augmenting_declarations.is_empty()
        {
            for augmentations in augmenting_declarations {
                let diag = create_diagnostic_for_node(containing_file.db, augmentations, &diagnostics::DECLARATION_AUGMENTS_DECLARATION_IN_ANOTHER_FILE_THIS_CANNOT_BE_SERIALIZED, &[]);
                let related = create_diagnostic_for_node(containing_file.db, primary_declaration, &diagnostics::THIS_IS_THE_DECLARATION_BEING_AUGMENTED_CONSIDER_MOVING_THE_AUGMENTING_DECLARATION_INTO_THE_SAME_FILE, &[]);
                diag.add_related_info(related);
                self.state.add_diagnostic(diag);
            }
        }
    }

    // tracker.go:137
    // ReportPrivateInBaseOfClassExpression implements checker.SymbolTracker.
    pub(crate) fn report_private_in_base_of_class_expression(
        &self,
        db: tsrs_ast::Db<'db>,
        property_name: &str,
    ) {
        let location = self.error_location();
        if let Some(location) = location {
            let diag = create_diagnostic_for_node(db, location, &diagnostics::PROPERTY_0_OF_EXPORTED_ANONYMOUS_CLASS_TYPE_MAY_NOT_BE_PRIVATE_OR_PROTECTED, &[&property_name]);
            if ast::is_variable_declaration(location.parent().unwrap()) {
                let related = create_diagnostic_for_node(
                    db,
                    location,
                    &diagnostics::ADD_A_TYPE_ANNOTATION_TO_THE_VARIABLE_0,
                    &[&self.error_declaration_name_with_fallback()],
                );
                diag.add_related_info(related);
            }
            self.state.add_diagnostic(diag);
        }
    }

    // tracker.go:150
    // ReportTruncationError implements checker.SymbolTracker.
    pub(crate) fn report_truncation_error(&self, db: tsrs_ast::Db<'db>) {
        let location = self.error_location();
        if let Some(location) = location {
            self.state.add_diagnostic(create_diagnostic_for_node(db, location, &diagnostics::THE_INFERRED_TYPE_OF_THIS_NODE_EXCEEDS_THE_MAXIMUM_LENGTH_THE_COMPILER_WILL_SERIALIZE_AN_EXPLICIT_TYPE_ANNOTATION_IS_NEEDED, &[]));
        }
    }

    // tracker.go:157
    fn error_fallback_node(&self) -> Option<P<'db, Node<'db>>> {
        let fallback_stack = self.fallback_stack.borrow();
        if !fallback_stack.is_empty() {
            return fallback_stack[fallback_stack.len() - 1];
        }
        None
    }

    // tracker.go:164
    fn error_location(&self) -> Option<P<'db, Node<'db>>> {
        let mut location = self.state.error_name_node.get();
        if location.is_none() {
            location = self.error_fallback_node();
        }
        location
    }

    // tracker.go:172
    fn error_declaration_name_with_fallback(&self) -> String {
        if self.state.error_name_node.get().is_some() {
            return scanner::declaration_name_to_string(self.state.error_name_node.get());
        }
        if self.error_fallback_node().is_some()
            && ast::get_name_of_declaration(self.error_fallback_node()).is_some()
        {
            return scanner::declaration_name_to_string(ast::get_name_of_declaration(
                self.error_fallback_node(),
            ));
        }
        if self.error_fallback_node().is_some()
            && ast::is_export_assignment(self.error_fallback_node().unwrap())
        {
            if self.error_fallback_node().unwrap().as_export_assignment().is_export_equals {
                return "export=".to_string();
            }
            return "default".to_string();
        }
        "(Missing)".to_string() // same fallback declarationNameToString uses when node is zero-width (ie, nameless)
    }

    // tracker.go:189
    // TrackSymbol implements checker.SymbolTracker.
    pub(crate) fn track_symbol(
        &self,
        c: &mut Checker<'db, 'cx>,
        symbol: P<'db, Symbol<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        meaning: SymbolFlags,
    ) -> bool {
        if symbol.flags().intersects(SymbolFlags::TypeParameter) {
            return false;
        }
        // When watching for a class expression symbol, record its usage without
        // reporting accessibility errors — the caller will handle visibility by
        // wrapping the class in a namespace.
        if self.watched_class_symbol.get() == Some(symbol) {
            self.class_symbol_tracked.set(true);
            return false;
        }

        self.handle_symbol_accessibility_error(
            c.db.config,
            &self.resolver.is_symbol_accessible(
                c,
                symbol,
                enclosing_declaration,
                meaning,
                true, /*shouldComputeAliasToMarkVisible*/
            ),
        )
    }

    // tracker.go:204
    pub(crate) fn handle_symbol_accessibility_error(
        &self,
        db: tsrs_ast::Db<'db>,
        symbol_accessibility_result: &SymbolAccessibilityResult<'db>,
    ) -> bool {
        if symbol_accessibility_result.accessibility == SymbolAccessibility::Accessible {
            // Add aliases back onto the possible imports list if they're not there so we can try them again with updated visibility info
            if !symbol_accessibility_result.aliases_to_make_visible.is_empty() {
                for &ref_ in &symbol_accessibility_result.aliases_to_make_visible {
                    // core.AppendIfUnique
                    let mut late_marked_statements = self.state.late_marked_statements.borrow_mut();
                    if !late_marked_statements.contains(&ref_) {
                        late_marked_statements.push(ref_);
                    }
                }
            }
            // TODO: Do all these accessibility checks inside/after the first pass in the checker when declarations are enabled, if possible

            // The checker should issue errors on unresolvable names, skip the declaration emit error for using a private/unreachable name for those
        } else if symbol_accessibility_result.accessibility != SymbolAccessibility::NotResolved {
            // Report error
            let diagnostic_context = self.state.diagnostic_context.borrow().clone();
            let error_info = diagnostic_context.get_diagnostic(db, symbol_accessibility_result);
            if let Some(info) = error_info {
                let mut diag_node = symbol_accessibility_result.error_node;
                if diag_node.is_none() {
                    diag_node = info.error_node;
                }
                if let Some(type_name) = info.type_name {
                    self.state.add_diagnostic(create_diagnostic_for_node(
                        db,
                        diag_node,
                        info.diagnostic_message,
                        &[
                            &scanner::get_text_of_node(type_name),
                            &symbol_accessibility_result.error_symbol_name,
                            &symbol_accessibility_result.error_module_name,
                        ],
                    ));
                } else {
                    self.state.add_diagnostic(create_diagnostic_for_node(
                        db,
                        diag_node,
                        info.diagnostic_message,
                        &[
                            &symbol_accessibility_result.error_symbol_name,
                            &symbol_accessibility_result.error_module_name,
                        ],
                    ));
                }
                return true;
            }
        }
        false
    }
}

// tracker.go:235
// SIG: node is `impl Into<Option<P<Node>>>` (was `P<Node>`): Go passes a possibly-nil node (handleSymbolAccessibilityError's
// diagNode) and NewDiagnosticForNode accepts nil; existing `P<Node>` callers compile unchanged.
pub fn create_diagnostic_for_node<'db>(
    db: tsrs_ast::Db<'db>,
    node: impl Into<Option<P<'db, Node<'db>>>>,
    message: &'static Message,
    args: &[&dyn Display],
) -> P<'db, Diagnostic<'db>> {
    checker::new_diagnostic_for_node(db, node.into(), Some(message), args)
}

impl<'db: 'cx, 'cx> ScopedSymbolTrackerSharedState<'db, 'cx> {
    // Called with the checker already borrowed, including by nested builder calls.
    pub(crate) fn report_expando_function_errors(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
    ) {
        if !self.isolated_declarations {
            return;
        }
        let props = self.resolver.get_properties_of_container_function(c, Some(node));
        for p in props {
            if ast::is_expando_property_declaration(p.value_declaration()) {
                let mut error_target = p.value_declaration().unwrap();
                if ast::is_binary_expression(error_target) {
                    error_target = error_target.as_binary_expression().left;
                }
                self.add_diagnostic(create_diagnostic_for_node(c.db.config, error_target, &diagnostics::ASSIGNING_PROPERTIES_TO_FUNCTIONS_WITHOUT_DECLARING_THEM_IS_NOT_SUPPORTED_WITH_ISOLATED_DECLARATIONS_ADD_AN_EXPLICIT_DECLARATION_FOR_THE_PROPERTIES_ASSIGNED_TO_THIS_FUNCTION, &[]));
            }
        }
    }

    // tracker.go:251
    pub(crate) fn add_diagnostic(&self, diag: P<'db, Diagnostic<'db>>) {
        self.diagnostics.borrow_mut().push(diag);
    }
}

// tracker.go:255
pub fn new_symbol_tracker<'db: 'cx, 'cx>(
    db: tsrs_ast::Db<'db>,
    resolver: transformers::ScopedResolver<'db, 'cx>,
    state: Rc<ScopedSymbolTrackerSharedState<'db, 'cx>>,
) -> Rc<ScopedSymbolTrackerImpl<'db, 'cx>> {
    Rc::new(ScopedSymbolTrackerImpl {
        db,
        resolver: resolver.clone(),
        state,
        fallback_stack: RefCell::new(Vec::new()),
        watched_class_symbol: Cell::new(None),
        class_symbol_tracked: Cell::new(false),
        get_isolated_declaration_error: create_get_isolated_declaration_errors(db, resolver),
    })
}
