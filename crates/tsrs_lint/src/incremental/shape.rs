//! What the lint results of other files can depend on in a file.
//!
//! `tsc --incremental` compares the file's `.d.ts`. That is not enough here: a rule can look at the declaration itself,
//! and the results of a cached file must be those of a full run. A [`Shape`] is made from the declaration text that
//! `EmitOptions::shape_text` asks for, and from what no declaration text shows.

use std::fmt::Write as _;
use std::sync::Mutex;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{self as ast, Kind, Node, SourceFile};
use tsrs_compiler::{Context, EmitOnly, EmitOptions, Program, WriteFileData};
use tsrs_core::tspath::{self, ComparePathsOptions};
use tsrs_core::{LanguageVariant, P};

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
    // Where the declaration emit fails or stops, `any` stands for a type, and nothing shows a change of that type.
    let is_complete = !declarations.contains("/*elided*/")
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
        if !declarations.contains(name) {
            continue;
        }
        let module = program.get_resolved_module_from_module_specifier(file, specifier);
        let resolved = module.map_or("", |module| module.resolved_file_name);
        // The same specifier can lead to another file.
        text.extend(["\0", name, "=", &relative_name(program, root, resolved)]);
        shown.extend(module_file(program, resolved));
    }

    // `no-deprecated` reads the tag from the declaration, and not every declaration keeps its comments when emitted.
    for (at, _) in source.match_indices("@deprecated") {
        let start = source[..at].rfind("/**").unwrap_or(at);
        let end = source[at..].find("*/").map_or(source.len(), |end| at + end + 2);
        let declaration = source[end..].trim_start().lines().next().unwrap_or_default();
        text.extend(["\0", &source[start..end], declaration]);
    }
    let mut facts = Facts {
        source,
        declarations: &declarations,
        reads_bodies: source.contains("function") || source.contains("class"),
        text,
    };
    facts.visit(file.as_node(), false);
    let signature = tsrs_incremental::compute_hash(&facts.text, false);
    Shape { signature, shown: (!has_unknown_module).then_some(shown) }
}

/// Whether an error of the declaration emit is only that another file could not write a name, which the text still has.
fn is_naming_error(code: i32) -> bool {
    // 4094: a private member of an anonymous class, which the text has as a public one.
    matches!(code, 2742 | 2883 | 4000..=4093 | 4095..=4111)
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

/// Collects the syntax of declarations that the checker or a rule reads across files.
struct Facts<'a> {
    source: &'a str,
    declarations: &'a str,
    /// Whether a function body can declare something of interest.
    reads_bodies: bool,
    text: String,
}

impl Facts<'_> {
    /// `in_body`: inside a function's body, where only the members of what the function returns can be seen from
    /// outside.
    fn visit(&mut self, node: P<Node>, in_body: bool) {
        match node.kind() {
            // Control flow analysis follows a call of an assertion function, or of one that never returns, only
            // through names with a type annotation.
            Kind::VariableDeclaration if !in_body => {
                self.add_if(node.type_node().is_some(), "typed", node);
            }
            Kind::Parameter
                if node
                    .parent()
                    .is_some_and(|parent| ast::is_parameter_property_declaration(node, parent)) =>
            {
                self.add_if(node.type_node().is_some(), "typed", node);
            }
            Kind::PropertyDeclaration => {
                self.add_if(node.type_node().is_some(), "typed", node);
                self.add_if(node.initializer().is_some(), "initialized", node);
                self.add_function_member(node);
            }
            Kind::PropertyAssignment => self.add_function_member(node),
            Kind::ExpressionStatement if !in_body => {
                let expression = node.expression().unwrap();
                if ast::is_binary_expression(expression) {
                    let right = expression.as_binary_expression().right();
                    if ast::is_function_like(right) && right.type_node().is_some() {
                        self.add("typed", expression.as_binary_expression().left);
                    }
                }
            }
            _ => {}
        }
        let body = if ast::is_function_like(node) {
            // As above: a call ends the control flow only if the return type is written as `never`.
            if !in_body && node.type_node().is_some_and(|node| node.kind() == Kind::NeverKeyword) {
                self.add("never", node.name().or_else(|| node.parent()?.name()).unwrap_or(node));
            }
            node.body()
        } else {
            None
        };
        node.for_each_child(&mut |child| {
            let is_body = Some(child) == body;
            if !is_body || self.reads_bodies {
                self.visit(child, in_body || is_body);
            }
            false
        });
    }

    // `unbound-method` tells a member that is a `function` from one that is an arrow function of the same type.
    fn add_function_member(&mut self, node: P<Node>) {
        self.add_if(node.initializer().is_some_and(ast::is_function_expression), "function", node);
    }

    fn add_if(&mut self, condition: bool, fact: &str, declaration: P<Node>) {
        if condition && let Some(name) = declaration.name() {
            self.add(fact, name);
        }
    }

    /// Adds `fact` about the declaration named `name`, unless no other file can see it.
    fn add(&mut self, fact: &str, name: P<Node>) {
        let (Some(start), Some(end)) = (name.pos().source_offset(), name.end().source_offset())
        else {
            return;
        };
        let name = self.source[start as usize..end as usize].trim();
        if !tsrs_scanner::is_identifier_text(name, LanguageVariant::Standard)
            || self.declarations.contains(name)
        {
            self.text.extend(["\0", fact, " ", name]);
        }
    }
}
