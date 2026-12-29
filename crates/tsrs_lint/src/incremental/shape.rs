//! What the lint results of other files can depend on in a file.
//!
//! `tsc --incremental` compares the file's `.d.ts`. That is not enough here: a rule can look at the declaration itself,
//! and the results of a cached file must be those of a full run. A [`Shape`] is made from the declaration text that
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

pub(super) struct Shape {
    /// Changes when the file starts to look different to others. The names in the file's declarations stand for
    /// themselves here: what they lead to can change without a change of the signature.
    pub(super) signature: String,
    /// The modules that those names lead to, but not a file with ambient modules. A change of another file either changes
    /// `signature` or cannot be seen through this file. `None` if they are not known.
    pub(super) shown: Option<FxHashSet<P<SourceFile>>>,
}

/// The shapes of `files`, which are TypeScript files. One without a declaration output is missing from the result.
pub(super) fn shapes(
    program: &'static Program,
    root: &str,
    files: Vec<P<SourceFile>>,
) -> FxHashMap<P<SourceFile>, Shape> {
    let shapes: Mutex<FxHashMap<P<SourceFile>, Shape>> = Mutex::default();
    let write_file = |_: &str, text: &str, data: &mut WriteFileData| {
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
pub(super) fn relative_name(program: &Program, root: &str, name: &str) -> String {
    if name.is_empty() || name.starts_with("bundled:") {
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
pub(super) fn module_file(program: &Program, name: &str) -> Option<P<SourceFile>> {
    if !program.command_line().project_references().is_empty() {
        let redirect = program.get_parse_file_redirect(name);
        if !redirect.is_empty() {
            return program.get_source_file(&redirect);
        }
    }
    program.get_source_file(name)
}

fn shape(
    program: &'static Program,
    root: &str,
    file: P<SourceFile>,
    declarations: &str,
    data: &WriteFileData,
) -> Shape {
    let source = file.text();
    let mut facts = Facts {
        declarations,
        names: declarations
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .collect(),
        text: String::new(),
        is_complete: true,
    };
    facts.visit(file.as_node());
    // Where the declaration emit fails or stops, `any` stands for a type, and nothing shows a change of that type. It
    // leaves out what has a syntax error.
    let is_complete = facts.is_complete
        && file.diagnostics().is_empty()
        && !declarations.contains("/*elided*/")
        && !declarations.contains("more elided ...*/")
        && data.diagnostics.iter().all(|error| is_naming_error(error.code()));
    let mut text = String::with_capacity(declarations.len() + 256);
    let mut shown: FxHashSet<P<SourceFile>> = FxHashSet::default();
    let mut has_unknown_module = !is_complete;
    let mut rest = if is_complete { declarations } else { source };
    while let Some((before, after)) = rest.split_once(MODULE_MARK) {
        text.push_str(before);
        let (name, after) = after.split_once("*/").unwrap_or((after, ""));
        text.push_str(&relative_name(program, root, name));
        match program.get_source_file(name) {
            Some(file) => shown.extend([file]),
            None => has_unknown_module = true,
        }
        rest = after;
    }
    text.push_str(rest);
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

    text.push_str(&facts.text);
    let signature = tsrs_incremental::compute_hash(&text, false);
    Shape { signature, shown: (!has_unknown_module).then_some(shown) }
}

/// Whether an error of the declaration emit is only that another file could not write a name, which the text still has.
fn is_naming_error(code: i32) -> bool {
    matches!(code, 2742 | 2883 | 4000..=4103 | 4106..=4108)
}

/// The start of the comment that has the file of a name from another module.
const MODULE_MARK: &str = "/*module:";

/// Whether the declarations import a type without a mark, from a module that the file does not import otherwise.
fn names_an_unmarked_module(file: P<SourceFile>, declarations: &str) -> bool {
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
    declarations: &'a str,
    /// The words of the declaration text.
    names: FxHashSet<&'a str>,
    text: String,
    /// Whether the declaration text has every member that other files can see.
    is_complete: bool,
}

impl Facts<'_> {
    fn visit(&mut self, node: P<Node>) {
        match node.kind() {
            Kind::Decorator => return,
            Kind::ExportAssignment => {
                self.is_complete &= self.shows_export(node.expression().unwrap());
                return;
            }
            Kind::ExpressionStatement => {
                self.is_complete &= self.shows_assignment(node.expression().unwrap());
                return;
            }
            // The text leaves out a member whose computed name is in error.
            Kind::ComputedPropertyName => {
                self.is_complete &= self.shows_text(node);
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
        if has_global_value(node) {
            self.text.extend(["\0", &source_text(node)]);
        }
        if ast::is_declaration(node) && !ast::is_source_file(node) {
            let is_hidden = node.name().is_some_and(|name| match name.kind() {
                Kind::PrivateIdentifier => true,
                Kind::Identifier => is_statement_like(node) && !self.names.contains(name.text()),
                _ => false,
            });
            if is_hidden {
                return;
            }
            write_declaration_facts(node, &mut self.text);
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

    fn shows_text(&self, node: P<Node>) -> bool {
        self.declarations.contains(&*source_text(node))
    }

    /// Whether the text shows all that `expression` stands for in an `export default` or `export =`: `C.B` can be a type,
    /// too, and the text has only that of the value.
    fn shows_export(&self, expression: P<Node>) -> bool {
        ast::is_identifier(expression)
            || !ast::is_entity_name_expression(expression)
            || self.shows_text(expression)
            || local_symbol(ast::get_first_identifier(expression)).is_none_or(|symbol| {
                !symbol.flags().intersects(SymbolFlags::Namespace | SymbolFlags::Alias)
            })
    }

    /// Whether the text shows the member that `expression` adds to a function, if it is a `f.member = ...`.
    fn shows_assignment(&self, expression: P<Node>) -> bool {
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
            && self.declarations.contains(&format!("namespace {} ", function.text()))
    }
}

fn source_text(node: P<Node>) -> String {
    ast::get_source_file_of_node(node).map_or_else(String::new, |file| {
        get_source_text_of_node_from_source_file(file, node, false /*trivia*/)
    })
}

/// Whether `node` is a constant whose value `prefer-find` can read in another file: one of a script or a global
/// namespace. One that is not exported counts, because it can be the value of one that is.
fn has_global_value(node: P<Node>) -> bool {
    ast::is_variable_declaration(node)
        && ast::is_var_const(node)
        && node.initializer().is_some_and(is_static_value)
        && (node.flags().intersects(NodeFlags::Ambient)
            || ast::get_source_file_of_node(node)
                .is_some_and(|file| !ast::is_external_or_common_js_module(file)))
}

/// Whether `expression` has a form that `prefer-find` evaluates.
fn is_static_value(expression: P<Node>) -> bool {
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
fn local_symbol(name: P<Node>) -> Option<P<Symbol>> {
    let file = ast::get_source_file_of_node(name)?;
    let symbol = file.locals()?.get().get(name.text())?;
    Some(symbol.export_symbol().unwrap_or(symbol))
}

/// Whether `declaration` declares a name of the file or a namespace, which the declaration text has if others can see it.
fn is_statement_like(declaration: P<Node>) -> bool {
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
