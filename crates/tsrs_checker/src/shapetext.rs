//! tsrs-only: what `EmitOptions::shape_text` adds to a declaration text (`InternalFlags::ShapeText`).
//!
//! The text stands for all that another file can see of a file, but a printed type does not tell what it was made from.
//! The checker and the lint rules look at the declarations of a type's members too: a spread copies a function of an
//! object but not a method of a class, and a doc comment deprecates a member. So the printer puts comments before what
//! it prints:
//!
//! - `/*<hash>*/`: the declarations of a type's members, or of a signature ([`write_declaration_facts`]).
//! - `/*module:<name>:<file>*/`: another file that a name, a member or a signature comes from. The name is that of the
//!   statement at the top level of the file, which can be hidden from others, or empty if there is none. After an `=`, it
//!   is one that the file exports.
//! - `/*#<number>*/`: a type that is printed again, without the comments inside it.
//! - `/*=<value>*/`: the value of a constant, which an enum of another file can use.
//! - `/*widening*/`: a type with literals that a `.d.ts` widens.
//! - `/*error*/ any`: the type of an expression in error, and `/*elided*/`: a type that the text does not have.

use std::fmt::Write as _;

use tsrs_scanner::get_source_text_of_node_from_source_file;

use crate::*;

/// Adds to `out` what the checker or a lint rule can read from `declaration` in another file, besides its type.
pub fn write_declaration_facts<'db>(declaration: P<'db, Node<'db>>, out: &mut String) {
    let Some(file) = ast::get_source_file_of_node(declaration) else { return };
    let text_of = |node: P<'db, Node<'db>>| {
        get_source_text_of_node_from_source_file(file, node, false /*trivia*/)
    };
    let is_function = ast::is_function_like(declaration);
    let _ = write!(out, "\0{}", declaration.kind() as i16);

    let modifiers = ast::get_combined_modifier_flags(declaration)
        & (ModifierFlags::Export
            | ModifierFlags::Default
            | ModifierFlags::Ambient
            | ModifierFlags::Static
            | ModifierFlags::Abstract
            | ModifierFlags::Accessor
            | ModifierFlags::Readonly
            | ModifierFlags::Private
            | ModifierFlags::Protected);
    if !modifiers.is_empty() {
        let _ = write!(out, " {:x}", modifiers.bits());
    }
    // `no-base-to-string` tells the members of `Object` by the name of the interface.
    if let Some(container) =
        declaration.parent().filter(|&node| ast::is_interface_declaration(node))
        && let Some(name) = container.name()
    {
        out.extend([" in ", name.text()]);
    }
    // A pattern has default values, which no other file can see.
    let name = declaration.name().filter(|&name| !ast::is_binding_pattern(name));
    if let Some(name) = name {
        out.push(' ');
        if ast::is_identifier(name) {
            out.push_str(name.text());
        } else {
            out.push_str(&text_of(name));
        }
    }

    // A namespace that declares only types is not a value.
    if ast::is_module_declaration(declaration) {
        let _ = write!(out, " {:?}", ast::get_module_instance_state(declaration));
    }

    // Control flow analysis follows a call of an assertion function, or of one that never returns, only through names
    // with a type annotation, and such a call ends the control flow only if the function has one.
    let annotation = declaration.type_node();
    if annotation.is_some_and(|node| !is_function || node.kind() == Kind::NeverKeyword) {
        out.push_str(" typed");
    }
    // A `this` that is not written as `void` is not `void` to `unbound-method`.
    if let Some(annotation) = annotation.filter(|_| ast::is_parameter_declaration(declaration)) {
        out.push_str(&text_of(annotation));
    }
    if ast::is_parameter_declaration(declaration) {
        let parameter = declaration.as_parameter_declaration();
        if parameter.dot_dot_dot_token().is_some() {
            out.push_str(" ...");
        }
        if parameter.question_token().is_some() {
            out.push_str(" ?");
        }
    }
    if ast::is_variable_declaration(declaration)
        && declaration.as_variable_declaration().exclamation_token().is_some()
    {
        out.push_str(" !");
    }
    let has_initializer = matches!(
        declaration.kind(),
        Kind::VariableDeclaration
            | Kind::Parameter
            | Kind::BindingElement
            | Kind::PropertyDeclaration
            | Kind::PropertyAssignment
    );
    if has_initializer && let Some(initializer) = declaration.initializer() {
        out.push_str(" =");
        // `unbound-method` tells a member that is a `function` from an arrow function of the same type.
        if ast::is_function_expression(initializer) {
            write_declaration_facts(initializer, out);
        }
    }
    if is_function {
        // `prefer-includes` compares the texts of the parameters, with the space before them. A name that is not an
        // identifier can stand for one of these two.
        let compares_text = name.is_some_and(|name| {
            !ast::is_identifier(name) || matches!(name.text(), "indexOf" | "includes")
        });
        for &parameter in declaration.parameters() {
            write_declaration_facts(parameter, out);
            if compares_text {
                out.push_str(&get_source_text_of_node_from_source_file(
                    file, parameter, true, /*trivia*/
                ));
            }
        }
    }

    // The doc comments, which can be on the member or the statement that has a function expression.
    let mut documented = Some(declaration);
    while let Some(node) = documented {
        if node.flags().intersects(NodeFlags::HasJSDoc) {
            let mut comments = Vec::new();
            tsrs_parser::append_jsdoc_comment_ranges(&mut comments, node, file.text());
            for comment in comments {
                let comment = &file.text()[comment.pos() as usize..comment.end() as usize];
                // One without a tag says nothing to a rule.
                if comment.contains('@') {
                    out.push_str(comment);
                }
            }
        }
        let is_whole = ast::is_class_element(node)
            || ast::is_type_element(node)
            || ast::is_object_literal_element(node)
            || ast::is_statement(node);
        documented = node.parent().filter(|_| !is_whole && !ast::is_parameter_declaration(node));
    }
}

/// The name of the statement at the top level of a file that `declaration` is in. Empty if it has none, or several.
fn top_level_name<'db>(declaration: P<'db, Node<'db>>) -> &'db str {
    let mut variable = None;
    let mut node = declaration;
    while let Some(parent) = node.parent().filter(|&parent| !ast::is_source_file(parent)) {
        if ast::is_variable_declaration(node) {
            variable = node.name();
        }
        node = parent;
    }
    let name = match node.kind() {
        Kind::VariableStatement => variable,
        Kind::FunctionDeclaration
        | Kind::ClassDeclaration
        | Kind::InterfaceDeclaration
        | Kind::TypeAliasDeclaration
        | Kind::EnumDeclaration
        | Kind::ModuleDeclaration
            if !ast::is_global_scope_augmentation(node) =>
        {
            match node.name() {
                None => return "default",
                name => name,
            }
        }
        Kind::ExportAssignment if !node.as_export_assignment().is_export_equals() => {
            return "default";
        }
        _ => None,
    };
    name.filter(|&name| ast::is_identifier(name)).map_or("", |name| name.text())
}

/// What the comments before one printed node say.
struct Marks<'db> {
    enclosing_file: Option<P<'db, SourceFile<'db>>>,
    text: String,
    /// The other files that the declarations are in, which `text` names by their position here.
    files: Vec<P<'db, SourceFile<'db>>>,
    /// Those files, with the names that the declarations are under.
    names: Vec<(P<'db, SourceFile<'db>>, &'db str)>,
    seen: FxHashSet<P<'db, Node<'db>>>,
}

impl<'db> Marks<'db> {
    fn file_of(&mut self, declaration: P<'db, Node<'db>>) {
        if let Some(file) = ast::get_source_file_of_node(declaration)
            && Some(file) != self.enclosing_file
        {
            let index = self.files.iter().position(|&known| known == file).unwrap_or_else(|| {
                self.files.push(file);
                self.files.len() - 1
            });
            let _ = write!(self.text, "\0@{index}");
            let name = (file, top_level_name(declaration));
            if !self.names.contains(&name) {
                self.names.push(name);
            }
        }
    }

    fn declaration<'cx>(&mut self, c: &mut Checker<'db, 'cx>, declaration: P<'db, Node<'db>>) {
        self.file_of(declaration);
        write_declaration_facts(declaration, &mut self.text);
        self.bases(c, declaration);
    }

    /// Adds the members that the class or interface member `declaration` overrides or implements: it inherits their doc
    /// comments. The text does not name the classes and interfaces that it inherits from.
    fn bases<'cx>(&mut self, c: &mut Checker<'db, 'cx>, declaration: P<'db, Node<'db>>) {
        let Some(mut container) = declaration.parent() else { return };
        if container.kind() == Kind::Constructor
            && let Some(class) = container.parent()
        {
            container = class;
        }
        let implemented = if ast::is_class_like(container) {
            ast::get_implements_heritage_clause_elements(container)
        } else {
            &[]
        };
        let extended = if ast::is_class_like(container) || ast::is_interface_declaration(container)
        {
            ast::get_heritage_elements(container, Kind::ExtendsKeyword)
        } else {
            &[]
        };
        let Some(symbol) = declaration.symbol() else { return };
        for &element in extended.iter().chain(implemented) {
            let mut base = c.get_type_at_location(element);
            if base.object_flags().intersects(ObjectFlags::Reference)
                && let Some(target) = base.target()
            {
                base = target;
            }
            if let Some(base_symbol) = base.symbol() {
                for &declaration in base_symbol.declarations() {
                    self.file_of(declaration);
                }
                if ast::has_static_modifier(declaration) {
                    base = c.get_type_of_symbol(base_symbol);
                }
            }
            if let Some(property) = c.get_property_of_type(base, symbol.name()) {
                for &declaration in property.declarations() {
                    if self.seen.insert(declaration) {
                        self.declaration(c, declaration);
                    }
                }
            }
        }
    }
}

/// Whether another file can see the implementation `node` of a function with overloads.
///
/// One that does not directly follow them counts as one more, and an overload that another file adds is compared with it.
pub fn shows_implementation<'db: 'cx, 'cx>(
    c: &mut Checker<'db, 'cx>,
    node: P<'db, Node<'db>>,
) -> bool {
    let Some(symbol) = c.get_symbol_of_declaration(node) else { return false };
    let file = ast::get_source_file_of_node(node);
    symbol.declarations().iter().any(|&other| ast::get_source_file_of_node(other) != file)
        || c.get_signatures_of_symbol(Some(symbol))
            .iter()
            .any(|signature| signature.declaration() == Some(node))
}

impl<'db: 'cx, 'cx> NodeBuilderImpl<'db, 'cx> {
    pub(crate) fn prints_shape_text(&self) -> bool {
        self.ctx().internal_flags.get().intersects(InternalFlags::ShapeText)
    }

    fn mark(&self, node: P<'db, Node<'db>>, text: &str) {
        self.e.add_synthetic_leading_comment(
            node,
            Kind::MultiLineCommentTrivia,
            text,
            false, /*hasTrailingNewLine*/
        );
    }

    fn mark_with(&self, node: P<'db, Node<'db>>, add: impl FnOnce(&mut Marks<'db>)) {
        if !self.prints_shape_text() {
            return;
        }
        let mut marks = Marks {
            enclosing_file: self.ctx().enclosing_file.get(),
            text: String::new(),
            files: Vec::new(),
            names: Vec::new(),
            seen: FxHashSet::default(),
        };
        add(&mut marks);
        for (file, name) in marks.names {
            self.mark(node, &format!("module:{name}:{}", file.file_name()));
        }
        if !marks.text.is_empty() {
            self.mark(node, &format!("{:x}", xxhash_rust::xxh3::xxh3_64(marks.text.as_bytes())));
        }
    }

    /// `node` starts with the name of `symbol`. If that is a module, `member` is the name in it that `node` goes on with.
    pub(crate) fn mark_module(
        &self,
        node: P<'db, Node<'db>>,
        symbol: P<'db, Symbol<'db>>,
        member: Option<P<'db, Symbol<'db>>>,
    ) {
        if !self.prints_shape_text() || symbol.flags().intersects(SymbolFlags::TypeParameter) {
            return;
        }
        let enclosing_file = self.ctx().enclosing_file.get();
        let mut last = enclosing_file;
        for &declaration in symbol.declarations() {
            // No declaration text has what a function declares, only the name.
            let is_local =
                ast::get_enclosing_block_scope_container(declaration).is_some_and(|scope| {
                    !matches!(scope.kind(), Kind::SourceFile | Kind::ModuleDeclaration)
                });
            if is_local && !ast::is_parameter_declaration(ast::get_root_declaration(declaration)) {
                self.mark(node, "elided");
            }
            let file = ast::get_source_file_of_node(declaration);
            if file != last
                && file != enclosing_file
                && let Some(file) = file
                && (ast::is_external_or_common_js_module(file)
                    || ast::is_module_declaration(declaration))
            {
                let (kind, name) = match member.filter(|_| ast::is_source_file(declaration)) {
                    Some(member)
                        if tsrs_scanner::is_identifier_text(
                            member.name(),
                            tsrs_core::LanguageVariant::Standard,
                        ) =>
                    {
                        ("=", member.name())
                    }
                    _ => ("", top_level_name(declaration)),
                };
                self.mark(node, &format!("module:{kind}{name}:{}", file.file_name()));
            }
            last = file;
        }
    }

    /// `node` is the object type `t`, with its members.
    pub(crate) fn mark_object_type(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
        t: P<'cx, Type<'db, 'cx>>,
    ) {
        self.mark_with(node, |marks| {
            // The instance of a class, which `no-misused-spread` reports, can have no members.
            for &declaration in t.symbol().map_or(&[][..], |symbol| symbol.declarations()) {
                if ast::is_class_like(declaration) {
                    marks.file_of(declaration);
                    write_declaration_facts(declaration, &mut marks.text);
                }
            }
            for &property in c.get_properties_of_type(t) {
                for &declaration in property.declarations() {
                    marks.declaration(c, declaration);
                }
            }
        });
    }

    /// `node` is made from `declarations`.
    pub(crate) fn mark_declarations(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
        declarations: impl IntoIterator<Item = P<'db, Node<'db>>>,
    ) {
        self.mark_with(node, |marks| {
            for declaration in declarations {
                marks.declaration(c, declaration);
            }
        });
    }

    /// `node` is `signature`.
    pub(crate) fn mark_signature(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
        signature: P<'cx, Signature<'db, 'cx>>,
    ) {
        let Some(declaration) = signature.declaration().filter(|_| self.prints_shape_text()) else {
            return;
        };
        // An alias of `never` prints as `never`.
        let is_never = declaration.type_node().is_some()
            && c.get_return_type_of_signature(signature).flags().intersects(TypeFlags::Never);
        self.mark_with(node, |marks| {
            marks.declaration(c, declaration);
            if is_never {
                marks.text.push_str(" never");
            }
        });
    }

    /// `node` is the first text of an object type, which [`Self::mark_repeated_type`] refers to.
    pub(crate) fn mark_first_type(&self, node: Option<P<'db, Node<'db>>>) {
        if let Some(node) = node.filter(|_| self.prints_shape_text()) {
            let number = self.shape_types.get() + 1;
            self.shape_types.set(number);
            self.mark(node, &format!("#{number}"));
        }
    }

    /// `node` is a copy of `first`, whose comments are not copied.
    pub(crate) fn mark_repeated_type(
        &self,
        node: Option<P<'db, Node<'db>>>,
        first: Option<P<'db, Node<'db>>>,
    ) {
        if let (Some(node), Some(first), true) = (node, first, self.prints_shape_text()) {
            self.e
                .set_synthetic_leading_comments(node, self.e.get_synthetic_leading_comments(first));
        }
    }

    /// `node` is a type whose literals widen in another variable: that of `on ? "a" : "b"`, but not of an annotation.
    pub(crate) fn mark_widening(&self, node: P<'db, Node<'db>>) {
        if self.prints_shape_text() {
            self.mark(node, "widening");
        }
    }

    /// `node` is the type of `declaration`.
    pub(crate) fn mark_constant(
        &self,
        c: &mut Checker<'db, 'cx>,
        node: P<'db, Node<'db>>,
        declaration: P<'db, Node<'db>>,
    ) {
        if self.prints_shape_text()
            && ast::is_variable_declaration(declaration)
            && ast::is_var_const(declaration)
            && declaration.type_node().is_none()
            && let Some(initializer) = declaration.initializer()
            && let Some(value) = c.evaluate(initializer, declaration).value
        {
            let value = format!("{value:?}");
            self.mark(node, &format!("={:x}", xxhash_rust::xxh3::xxh3_64(value.as_bytes())));
        }
    }
}
