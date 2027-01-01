//! What the lint results of other files can depend on in a file.
//!
//! `tsc --incremental` compares the file's `.d.ts`. That is not enough here: a rule can look at the declaration itself,
//! and the results of a cached file must be those of a full run. A [`Shape<'db>`] is made from the declaration text that
//! `EmitOptions::shape_text` asks for, and from what no declaration text shows.

use std::fmt::Write as _;
use std::sync::Mutex;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{
    self as ast, Kind, ModifierFlags, Node, NodeFlags, SourceFile, Symbol, SymbolFlags,
};
use tsrs_checker::shapetext::write_declaration_facts;
use tsrs_compiler::{Context, EmitOnly, EmitOptions, Program, WriteFileData};
use tsrs_core::tspath::{self, ComparePathsOptions};
use tsrs_core::{LanguageVariant, P};
use tsrs_scanner::{get_source_text_of_node_from_source_file, is_identifier_text};

use super::parts::{
    Different, Name, Names, PartHashes, Parts, declared_names, name_of, parts, words_of,
};
use super::printed::{Mark, Printed, write_module_mark};

pub(super) struct Shape<'db> {
    /// Changes when the file starts to look different to others. The names in the file's declarations stand for
    /// themselves here: what they lead to can change without a change of the signature.
    pub(super) signature: String,
    /// The modules that those names lead to, but not a file with ambient modules. A change of another file either changes
    /// `signature` or cannot be seen through this file. `None` if they are not known.
    pub(super) shown: Option<FxHashSet<P<'db, SourceFile<'db>>>>,
    /// The same for each name. `None` for a file that others see as a whole: a script, or one with something unknown.
    pub(super) parts: Option<Parts<'db>>,
}

impl<'db> Shape<'db> {
    /// The names that look different. `old` is what the last run stored of the parts, if it did, and `is_same_text` tells
    /// whether the signature is the same.
    pub(super) fn different_names(
        &self,
        is_same_text: bool,
        old: Option<&PartHashes>,
        different: &Different<'db>,
        shapes: &FxHashMap<P<'db, SourceFile<'db>>, Shape<'db>>,
    ) -> Names {
        match (&self.parts, old) {
            (Some(parts), old) if is_same_text || old.is_some() => {
                let old = old.filter(|_| !is_same_text);
                parts.different_names(old, different, |module, name| {
                    shapes
                        .get(&module)
                        .and_then(|shape| shape.parts.as_ref())
                        .is_some_and(|parts| parts.declares(name))
                })
            }
            _ => {
                let leads_to_different = self
                    .shown
                    .as_ref()
                    .is_none_or(|shown| shown.iter().any(|module| different.contains_key(module)));
                if is_same_text && !leads_to_different {
                    Names::These(FxHashSet::default())
                } else {
                    Names::All
                }
            }
        }
    }
}

/// The shapes of `files`, which are TypeScript files. One without a declaration output is missing from the result.
pub(super) fn shapes<'db>(
    program: &Program<'db>,
    root: &str,
    files: Vec<P<'db, SourceFile<'db>>>,
) -> FxHashMap<P<'db, SourceFile<'db>>, Shape<'db>> {
    let shapes: Mutex<FxHashMap<P<'db, SourceFile<'db>>, Shape<'db>>> = Mutex::default();
    let write_file = |_: &str, text: &str, data: &mut WriteFileData<'db>| {
        if let Some(file) = data.source_file {
            let shape = shape(program, root, file, text, data);
            shapes.lock().unwrap().insert(file, shape);
        }
        Ok(())
    };
    if !files.is_empty() {
        program.emit(
            &Context::default(),
            &EmitOptions {
                target_source_files: Some(files),
                emit_only: EmitOnly::EmitOnlyBuilderSignature,
                write_file: Some(&write_file),
                shape_text: true,
                ..Default::default()
            },
        );
    }
    shapes.into_inner().unwrap()
}

/// `name` relative to the tsconfig's directory, so that a signature holds in another checkout.
pub(super) fn relative_name<'db>(program: &Program<'db>, root: &str, name: &str) -> String {
    if name.starts_with("bundled:")
        || tspath::path_is_absolute(root) != tspath::path_is_absolute(name)
    {
        return name.to_owned();
    }
    tspath::get_relative_path_from_directory(
        root,
        name,
        &ComparePathsOptions {
            current_directory: root.to_owned(),
            use_case_sensitive_file_names: program.use_case_sensitive_file_names(),
        },
    )
}

/// The file of the program that a module resolves to: the source of a referenced project, not its output.
pub(super) fn module_file<'db>(
    program: &Program<'db>,
    name: &str,
) -> Option<P<'db, SourceFile<'db>>> {
    if !program.command_line().project_references().is_empty() {
        let redirect = program.get_parse_file_redirect(name);
        if !redirect.is_empty() {
            return program.get_source_file(&redirect);
        }
    }
    program.get_source_file(name)
}

fn shape<'db>(
    program: &Program<'db>,
    root: &str,
    file: P<'db, SourceFile<'db>>,
    declarations: &str,
    data: &WriteFileData<'db>,
) -> Shape<'db> {
    let printed = Printed::new(declarations);
    let mut facts = Facts {
        printed: &printed,
        names: words_of(declarations).collect(),
        text: String::new(),
        of_names: Vec::new(),
        is_script: !ast::is_external_or_common_js_module(file),
        is_complete: true,
    };
    facts.visit_statements(file);
    // Where the declaration emit fails or stops, `any` stands for a type, and nothing shows a change of that type. It
    // leaves out what has a syntax error.
    let is_complete = facts.is_complete
        && file.diagnostics().is_empty()
        && !declarations.contains("/*elided*/")
        && !declarations.contains("more elided ...*/")
        && data.diagnostics.iter().all(|error| is_naming_error(error.code()));
    let mut text = String::with_capacity(declarations.len() + 256);
    let mut shown: FxHashSet<P<'db, SourceFile<'db>>> = FxHashSet::default();
    let mut has_unknown_module = !is_complete;
    if is_complete {
        let mut end = 0;
        for (range, mark) in printed.marks_in(&(0..declarations.len())) {
            let &Mark::Module { name, file } = mark else { continue };
            let Some(module) = program.get_source_file(file) else {
                // A `*/` in the path ends the comment of the printer too early.
                has_unknown_module = true;
                continue;
            };
            text.push_str(&declarations[end..range.start]);
            write_module_mark(&mut text, name, &relative_name(program, root, file));
            shown.insert(module);
            end = range.end;
        }
        text.push_str(&declarations[end..]);
    } else {
        text.push_str(file.text());
    }
    has_unknown_module = has_unknown_module || names_an_unmarked_module(file, &text);
    let declarations = text.clone();
    // How other files see this one's default export.
    let format = program.get_source_file_meta_data(file.path()).implied_node_format;
    let _ = write!(text, "\0{is_complete}\0{format:?}");

    for &specifier in file.imports() {
        let name = specifier.text();
        if !['"', '\''].iter().any(|quote| declarations.contains(&format!("{quote}{name}{quote}")))
        {
            continue;
        }
        let module = program.get_resolved_module_from_module_specifier(file, specifier);
        let resolved = module.map_or("", |module| module.resolved_file_name);
        // The same specifier can lead to another file.
        text.extend(["\0", name, "=", &relative_name(program, root, resolved)]);
        shown.extend(module_file(program, resolved));
    }

    for (_, facts) in &facts.of_names {
        text.push_str(facts);
    }
    let signature = tsrs_incremental::compute_hash(&text, false);
    let is_module = ast::is_external_module(file) && !file.is_js();
    let parts = if is_module && !has_unknown_module {
        facts.of_names.push((Vec::new(), format!("\0{format:?}")));
        parts(program, root, file, &printed, &facts.of_names)
    } else {
        None
    };
    Shape { signature, shown: (!has_unknown_module).then_some(shown), parts }
}

/// Whether an error of the declaration emit is only that another file could not write a name, which the text still has.
fn is_naming_error(code: i32) -> bool {
    matches!(code, 2742 | 2883 | 4000..=4103 | 4106..=4108)
}

/// Whether the declarations import a type without a mark, from a module that the file does not import otherwise.
fn names_an_unmarked_module<'db>(file: P<'db, SourceFile<'db>>, declarations: &str) -> bool {
    ["import(\"", "import('"].iter().any(|start| {
        declarations.split(start).skip(1).any(|rest| {
            let name = rest.split(['"', '\'']).next().unwrap_or_default();
            !file.imports().iter().any(|specifier| specifier.text() == name)
        })
    })
}

/// Collects what the declarations that are written out in the declaration text do not show there. What is in a function's
/// body or an initializer is seen through its type, and the printer looks at the declarations that a type is made from.
struct Facts<'a> {
    printed: &'a Printed<'a>,
    /// The words of the declaration text.
    names: FxHashSet<&'a str>,
    text: String,
    /// The facts of each statement, import and export, with the names that they are about.
    of_names: Vec<(Vec<Name>, String)>,
    /// Whether every other file can see the declarations.
    is_script: bool,
    /// Whether the declaration text has every member that other files can see.
    is_complete: bool,
}

impl Facts<'_> {
    fn visit_statements<'db>(&mut self, file: P<'db, SourceFile<'db>>) {
        for &statement in file.statements().nodes() {
            // Of an import or export, only the names in it are declarations.
            let elements = match statement.kind() {
                Kind::ImportDeclaration => statement.as_import_declaration().import_clause(),
                Kind::ExportDeclaration => statement.as_export_declaration().export_clause(),
                _ => {
                    self.visit(statement);
                    self.add_names(declared_names(statement).unwrap_or_default());
                    continue;
                }
            };
            let Some(clause) = elements else { continue };
            let mut nodes = vec![clause];
            while let Some(node) = nodes.pop() {
                match node.kind() {
                    Kind::NamedImports | Kind::NamedExports => {}
                    _ => {
                        if let Some(name) = node.name() {
                            self.declare(node);
                            self.add_names(vec![name_of(name.text())]);
                        }
                    }
                }
                if !matches!(node.kind(), Kind::ImportSpecifier | Kind::ExportSpecifier) {
                    node.for_each_child(&mut |child| {
                        if !ast::is_identifier(child) {
                            nodes.push(child);
                        }
                        false
                    });
                }
            }
        }
    }

    /// The facts that were collected since the last call are about `names`.
    fn add_names(&mut self, names: Vec<Name>) {
        if !self.text.is_empty() {
            self.of_names.push((names, std::mem::take(&mut self.text)));
        }
    }

    /// Adds the facts of `node`, but not of what is in it. Is `false` if no other file can see it.
    fn declare<'db>(&mut self, node: P<'db, Node<'db>>) -> bool {
        if ast::is_declaration(node) && !ast::is_source_file(node) {
            let is_hidden = node.name().is_some_and(|name| match name.kind() {
                Kind::PrivateIdentifier => true,
                Kind::Identifier => is_statement_like(node) && !self.names.contains(name.text()),
                _ => false,
            });
            if is_hidden {
                return false;
            }
            write_declaration_facts(node, &mut self.text);
        }
        true
    }

    fn visit<'db>(&mut self, node: P<'db, Node<'db>>) {
        match node.kind() {
            Kind::Decorator => return,
            Kind::ExportAssignment => {
                self.is_complete &= shows_export(node.expression().unwrap());
                return;
            }
            Kind::ExpressionStatement => {
                self.is_complete &= self.shows_assignment(node.expression().unwrap());
                return;
            }
            // The text leaves out a `var` inside another statement.
            Kind::VariableDeclarationList => {
                let is_top_level = node.parent().is_some_and(|statement| {
                    ast::is_variable_statement(statement)
                        && statement.parent().is_some_and(|parent| {
                            matches!(parent.kind(), Kind::SourceFile | Kind::ModuleBlock)
                        })
                });
                if !is_top_level && !node.flags().intersects(NodeFlags::BlockScoped) {
                    let list = node.as_variable_declaration_list().declarations;
                    self.is_complete &= !self.is_script
                        && !list.nodes().iter().any(|&declaration| self.names_bound(declaration));
                }
            }
            // The text leaves out a member whose computed name is in error.
            Kind::ComputedPropertyName => {
                self.is_complete &= self.printed.has_code(&source_text(node));
                return;
            }
            _ => {}
        }
        // It leaves out an `export` inside another statement, which is an error.
        if ast::has_syntactic_modifier(node, ModifierFlags::Export) {
            self.is_complete &= node.parent().is_some_and(|parent| {
                matches!(parent.kind(), Kind::SourceFile | Kind::ModuleBlock)
            });
        }
        // Or a modifier that a member of a type cannot have.
        if node.parent().is_some_and(|parent| {
            matches!(parent.kind(), Kind::InterfaceDeclaration | Kind::TypeLiteral)
        }) {
            self.is_complete &= !ast::has_syntactic_modifier(
                node,
                ModifierFlags::Modifier.difference(ModifierFlags::Readonly),
            );
        }
        if has_global_value(node) {
            self.text.extend(["\0", &source_text(node)]);
        }
        if !self.declare(node) {
            return;
        }
        let body = if ast::is_function_like(node) { node.body() } else { None };
        let initializer = match node.kind() {
            Kind::VariableDeclaration
            | Kind::Parameter
            | Kind::BindingElement
            | Kind::PropertyDeclaration
            | Kind::EnumMember => node.initializer(),
            _ => None,
        };
        node.for_each_child(&mut |child| {
            if Some(child) != body && Some(child) != initializer {
                self.visit(child);
            }
            false
        });
    }

    /// Whether the text has a name that `declaration` binds.
    fn names_bound<'db>(&self, declaration: P<'db, Node<'db>>) -> bool {
        declaration.name().is_some_and(|name| {
            if ast::is_binding_pattern(name) {
                let elements = name.as_binding_pattern().elements();
                elements.nodes().iter().any(|&element| self.names_bound(element))
            } else {
                self.names.contains(name.text())
            }
        })
    }

    /// Whether the text shows the member that `expression` adds to a function, if it is a `f.member = ...`.
    fn shows_assignment<'db>(&self, expression: P<'db, Node<'db>>) -> bool {
        if expression.symbol().is_none() || !ast::is_binary_expression(expression) {
            return true;
        }
        let member = expression.as_binary_expression().left;
        let function = ast::get_leftmost_access_expression(member);
        if !ast::is_identifier(function)
            || !self.names.contains(function.text())
            || local_symbol(function)
                .is_some_and(|symbol| !symbol.flags().intersects(SymbolFlags::Function))
        {
            // The type of a variable shows it.
            return true;
        }
        let is_named = !ast::is_element_access_expression(member) || {
            let name = member.as_element_access_expression().argument_expression;
            ast::is_string_literal_like(name)
                && is_identifier_text(name.text(), LanguageVariant::Standard)
        };
        // The text has the member in a namespace with the name of the function, but not if the function has no body. Then,
        // or if the function is merged with a namespace, one that is written in the file can look like it.
        let has_own_namespace =
            expression.symbol().and_then(|symbol| symbol.parent()).is_some_and(|symbol| {
                !symbol.flags().intersects(SymbolFlags::Namespace)
                    && symbol.declarations().iter().any(|declaration| declaration.body().is_some())
            });
        is_named
            && has_own_namespace
            && self.printed.has_code(&format!("namespace {} ", function.text()))
    }
}

/// Whether the text shows all that `expression` stands for in an `export default` or `export =`: `C.B` can be a type, too,
/// and the text of the export has only that of the value.
fn shows_export<'db>(expression: P<'db, Node<'db>>) -> bool {
    ast::is_identifier(expression)
        || !ast::is_entity_name_expression(expression)
        || local_symbol(ast::get_first_identifier(expression)).is_none_or(|symbol| {
            !symbol.flags().intersects(SymbolFlags::Namespace | SymbolFlags::Alias)
        })
}

fn source_text<'db>(node: P<'db, Node<'db>>) -> String {
    ast::get_source_file_of_node(node).map_or_else(String::new, |file| {
        get_source_text_of_node_from_source_file(file, node, false /*trivia*/)
    })
}

/// Whether `node` is a constant whose value `prefer-find` can read in another file: one of a script or a global
/// namespace. One that is not exported counts, because it can be the value of one that is.
fn has_global_value<'db>(node: P<'db, Node<'db>>) -> bool {
    ast::is_variable_declaration(node)
        && ast::is_var_const(node)
        && node.initializer().is_some_and(is_static_value)
        && (node.flags().intersects(NodeFlags::Ambient)
            || ast::get_source_file_of_node(node)
                .is_some_and(|file| !ast::is_external_or_common_js_module(file)))
}

/// Whether `expression` has a form that `prefer-find` evaluates.
fn is_static_value<'db>(expression: P<'db, Node<'db>>) -> bool {
    match expression.kind() {
        Kind::StringLiteral
        | Kind::NoSubstitutionTemplateLiteral
        | Kind::NumericLiteral
        | Kind::BigIntLiteral
        | Kind::TrueKeyword
        | Kind::FalseKeyword
        | Kind::NullKeyword
        | Kind::Identifier => true,
        Kind::PrefixUnaryExpression => {
            is_static_value(expression.as_prefix_unary_expression().operand)
        }
        Kind::ParenthesizedExpression
        | Kind::AsExpression
        | Kind::TypeAssertionExpression
        | Kind::NonNullExpression => expression.expression().is_some_and(is_static_value),
        _ => false,
    }
}

/// What the file of `name` declares or imports under this name.
fn local_symbol<'db>(name: P<'db, Node<'db>>) -> Option<P<'db, Symbol<'db>>> {
    let file = ast::get_source_file_of_node(name)?;
    let symbol = file.locals()?.get().get(name.text())?;
    Some(symbol.export_symbol().unwrap_or(symbol))
}

/// Whether `declaration` declares a name of the file or a namespace, which the declaration text has if others can see it.
fn is_statement_like<'db>(declaration: P<'db, Node<'db>>) -> bool {
    matches!(
        declaration.kind(),
        Kind::VariableDeclaration
            | Kind::BindingElement
            | Kind::FunctionDeclaration
            | Kind::ClassDeclaration
            | Kind::InterfaceDeclaration
            | Kind::TypeAliasDeclaration
            | Kind::EnumDeclaration
            | Kind::ModuleDeclaration
            | Kind::ImportClause
            | Kind::ImportSpecifier
            | Kind::NamespaceImport
            | Kind::ImportEqualsDeclaration
    )
}
