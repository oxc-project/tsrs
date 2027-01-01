//! What other files see of a module, name by name.
//!
//! A file that imports one name of a module does not depend on the others, unless the declaration of that name leads to
//! them. So the declaration text of a module is split into a [`Part<'db>`] for each name that its top level declares, exports
//! or imports. A part looks different if its text does, or if it leads to something that looks different: another name of
//! the module, which its text has as a word, or a name of another module ([`Part::shown`]).

use std::fmt::Write as _;
use std::hash::Hash;
use std::ops::Range;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{self as ast, Kind, ModifierFlags, Node, SourceFile};
use tsrs_compiler::Program;
use tsrs_core::tspath::Path;
use tsrs_core::{ModuleKind, P, ScriptKind};
use xxhash_rust::xxh3::xxh3_64;

use super::printed::{Mark, Printed, write_module_mark};
use super::shape::{module_file, relative_name};

/// Stands for a name. Two names of a module can share a number, and then a part, too.
pub(super) type Name = u32;

/// Stands for what the top level of a module has besides names. A change of it can be seen through every name.
pub(super) const REST: Name = 0;

pub(super) fn name_of(text: &str) -> Name {
    (xxh3_64(text.as_bytes()) as Name).max(1)
}

/// The words of `text`: its names, and more.
pub(super) fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_ascii() && !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .filter(|word| !word.is_empty())
}

/// The hash of each part, in the order of the declarations: the types of a union are printed in this order.
pub(super) type PartHashes = Vec<(Name, u64)>;

/// Some names of a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Names {
    /// All of them, or some that are not known.
    All,
    These(FxHashSet<Name>),
}

impl Names {
    pub(super) fn is_empty(&self) -> bool {
        matches!(self, Names::These(names) if names.is_empty())
    }

    pub(super) fn has_one_of(&self, others: &Names) -> bool {
        match (self, others) {
            (Names::All, others) | (others, Names::All) => !others.is_empty(),
            (Names::These(names), Names::These(others)) => !names.is_disjoint(others),
        }
    }

    pub(super) fn has_all_of(&self, others: &Names) -> bool {
        match (self, others) {
            (Names::All, _) => true,
            (_, Names::All) => false,
            (Names::These(names), Names::These(others)) => others.is_subset(names),
        }
    }

    /// Adds `others`, and returns those that are new.
    pub(super) fn add(&mut self, others: Names) -> Names {
        match (&mut *self, others) {
            (Names::All, _) => Names::These(FxHashSet::default()),
            (_, Names::All) => {
                *self = Names::All;
                Names::All
            }
            (Names::These(names), Names::These(mut others)) => {
                others.retain(|&name| names.insert(name));
                Names::These(others)
            }
        }
    }
}

/// The names that look different, by module.
pub(super) type Different<'db> = FxHashMap<P<'db, SourceFile<'db>>, Names>;

/// What a declaration leads to in another module.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Lead {
    /// Something that no name is known for.
    Any,
    /// A name that the module exports, or should.
    Export(Name),
    /// The name of a declaration, which can be one that only the module itself sees.
    Declaration(Name),
}

struct Part<'db> {
    name: Name,
    hash: u64,
    /// Whether the module declares the name, and not only imports or exports it.
    is_declared: bool,
    /// The words of the text, some of which are names of the module.
    words: FxHashSet<Name>,
    /// What the text leads to in other modules.
    shown: FxHashSet<(P<'db, SourceFile<'db>>, Lead)>,
}

pub(super) struct Parts<'db> {
    parts: Vec<Part<'db>>,
    /// The modules of `export * from`.
    stars: Vec<P<'db, SourceFile<'db>>>,
}

impl<'db> Parts<'db> {
    pub(super) fn hashes(&self) -> PartHashes {
        self.parts.iter().map(|part| (part.name, part.hash)).collect()
    }

    pub(super) fn declares(&self, name: Name) -> bool {
        self.parts.iter().any(|part| part.is_declared && part.name == name)
    }

    /// The names that look different. `old` is what the last run stored, or `None` if the text is the same. `declares`
    /// tells whether the text of a module that looks different has a declaration with a name.
    pub(super) fn different_names(
        &self,
        old: Option<&PartHashes>,
        different: &Different<'db>,
        declares: impl Fn(P<'db, SourceFile<'db>>, Name) -> bool,
    ) -> Names {
        let mut names: FxHashSet<Name> = FxHashSet::default();
        if let Some(old) = old {
            let new = self.hashes();
            let names_of =
                |parts: &PartHashes| -> Vec<Name> { parts.iter().map(|&(name, _)| name).collect() };
            if !is_in_order(&names_of(old), &names_of(&new)) {
                return Names::All;
            }
            let (old, new): (FxHashSet<_>, FxHashSet<_>) =
                (old.iter().copied().collect(), new.into_iter().collect());
            names.extend(old.symmetric_difference(&new).map(|&(name, _)| name));
        }
        let is_different = |&(module, lead): &(P<'db, SourceFile<'db>>, Lead)| {
            different.get(&module).is_some_and(|names| match (names, lead) {
                (Names::All, _) | (_, Lead::Any) => true,
                (Names::These(names), Lead::Export(name)) => names.contains(&name),
                (Names::These(names), Lead::Declaration(name)) => {
                    names.contains(&name) || !declares(module, name)
                }
            })
        };
        names.extend(
            self.parts
                .iter()
                .filter(|part| part.shown.iter().any(is_different))
                .map(|part| part.name),
        );
        // The names whose declarations lead to one of these.
        let mut found = names.len();
        while found > 0 {
            let leading: Vec<Name> = self
                .parts
                .iter()
                .filter(|part| !names.contains(&part.name) && !part.words.is_disjoint(&names))
                .map(|part| part.name)
                .collect();
            found = leading.len();
            names.extend(leading);
        }
        if names.contains(&REST) {
            return Names::All;
        }
        for star in &self.stars {
            match different.get(star) {
                Some(Names::All) => return Names::All,
                Some(Names::These(others)) => {
                    let default = name_of("default");
                    names.extend(others.iter().copied().filter(|&name| name != default));
                }
                None => {}
            }
        }
        Names::These(names)
    }
}

/// Whether what both lists have is in the same order.
pub(super) fn is_in_order<T: Eq + Hash>(old: &[T], new: &[T]) -> bool {
    let (in_old, in_new): (FxHashSet<&T>, FxHashSet<&T>) =
        (old.iter().collect(), new.iter().collect());
    let old = old.iter().filter(|item| in_new.contains(item));
    old.eq(new.iter().filter(|item| in_old.contains(item)))
}

#[derive(Default)]
struct Draft<'db> {
    text: String,
    words: FxHashSet<Name>,
    shown: FxHashSet<(P<'db, SourceFile<'db>>, Lead)>,
    /// Whether the module declares the name, and not only imports or exports it.
    is_declared: bool,
}

impl<'db> Draft<'db> {
    fn add_text(&mut self, text: &str) {
        self.text.push_str(text);
        self.words.extend(words_of(text).map(name_of));
    }
}

/// Where a module specifier of the file leads.
#[derive(Clone, Copy)]
struct Target<'db> {
    file_name: &'db str,
    module: Option<P<'db, SourceFile<'db>>>,
}

struct Drafts<'a, 'db> {
    program: &'a Program<'db>,
    root: &'a str,
    printed: &'a Printed<'a>,
    targets: FxHashMap<&'db str, Target<'db>>,
    /// The names in the order of their declarations, with one again for each declaration that does not follow another of
    /// the same name.
    declared: Vec<Name>,
    by_name: FxHashMap<Name, Draft<'db>>,
    stars: Vec<P<'db, SourceFile<'db>>>,
}

/// The parts of `file`, a module whose declaration text is `printed`. `facts` has what the text does not show, with the
/// names it belongs to. `None` if the module can only be seen as a whole.
pub(super) fn parts<'db>(
    program: &Program<'db>,
    root: &str,
    file: P<'db, SourceFile<'db>>,
    printed: &Printed,
    facts: &[(Vec<Name>, String)],
) -> Option<Parts<'db>> {
    let mut targets: FxHashMap<&str, Target<'db>> = FxHashMap::default();
    for &specifier in file.imports() {
        let resolved = program
            .get_resolved_module_from_module_specifier(file, specifier)
            .map_or("", |module| module.resolved_file_name);
        let module = module_file(program, resolved);
        let known = targets.insert(specifier.text(), Target { file_name: resolved, module });
        // The attributes of an import can lead to another file.
        if known.is_some_and(|known| known.file_name != resolved) {
            return None;
        }
    }
    // The words of the text are not names if a part of one is written as its code.
    if printed.text.contains("\\u") {
        return None;
    }
    let mut drafts = Drafts {
        program,
        root,
        printed,
        targets,
        declared: Vec::new(),
        by_name: FxHashMap::default(),
        stars: Vec::new(),
    };
    drafts.draft(REST);

    {
        let parse_db = tsrs_core::arena::Graph::new(64 << 10);
        let options = ast::SourceFileParseOptions {
            file_name: "/shape.d.ts".to_owned(),
            path: Path::from("/shape.d.ts"),
            ..Default::default()
        };
        let parsed = tsrs_parser::parse_source_file_owned(
            &parse_db,
            options,
            printed.text.to_owned(),
            ScriptKind::TS,
        );
        if !parsed.diagnostics().is_empty() {
            return None;
        }
        drafts.add_statements(parsed.statements().nodes())?;
    }
    for (names, text) in facts {
        let is_known =
            !names.is_empty() && names.iter().all(|name| drafts.by_name.contains_key(name));
        for &name in if is_known { &names[..] } else { &[REST] } {
            drafts.draft(name).text.push_str(text);
        }
    }

    let exports = file.symbol().and_then(|symbol| symbol.exports());
    let is_complete = exports.is_none_or(|exports| {
        (0..exports.len()).all(|index| {
            let name = exports.entry(index).0;
            name == ast::INTERNAL_SYMBOL_NAME_EXPORT_STAR
                || drafts.by_name.contains_key(&name_of(name))
        })
    });
    if !is_complete {
        return None;
    }
    // Only the order of declarations can be seen, and it is that of the parts. The other names are in one that does not
    // depend on the text.
    let Drafts { declared, mut by_name, stars, .. } = drafts;
    let mut seen: FxHashSet<Name> = FxHashSet::from_iter([REST]);
    let in_order: Vec<Name> = declared.iter().copied().filter(|&name| seen.insert(name)).collect();
    let is_repeated = declared.iter().filter(|&&name| name != REST).count() > in_order.len();
    if is_repeated {
        let _ = write!(by_name.get_mut(&REST).unwrap().text, "\0{declared:?}");
    }
    let mut others: Vec<Name> = by_name
        .keys()
        .copied()
        .filter(|name| *name == REST || !by_name[name].is_declared)
        .collect();
    others.sort_unstable();
    let parts = in_order.into_iter().chain(others).map(|name| {
        let draft = by_name.remove(&name).unwrap();
        Part {
            name,
            hash: xxh3_64(draft.text.as_bytes()),
            is_declared: draft.is_declared,
            words: draft.words,
            shown: draft.shown,
        }
    });
    Some(Parts { parts: parts.collect(), stars })
}

impl<'db> Drafts<'_, 'db> {
    fn draft(&mut self, name: Name) -> &mut Draft<'db> {
        self.by_name.entry(name).or_default()
    }

    fn text_of<'syntax>(&self, node: P<'syntax, Node<'syntax>>) -> Option<&str> {
        self.printed.text.get(range_of(node)?)
    }

    fn add_statements<'syntax>(&mut self, statements: &[P<'syntax, Node<'syntax>>]) -> Option<()> {
        let names: Vec<Vec<Name>> = statements
            .iter()
            .map(|&node| declared_names(node).unwrap_or_else(|| vec![REST]))
            .collect();
        // The statements that have the same type: only one of them has all the marks of it.
        let mut with_type: FxHashMap<u32, Vec<usize>> = FxHashMap::default();
        for (index, &statement) in statements.iter().enumerate() {
            for (_, mark) in self.printed.marks_in(&range_of(statement)?) {
                let &Mark::Type(number) = mark else { continue };
                let indices = with_type.entry(number).or_default();
                if indices.last() != Some(&index) {
                    indices.push(index);
                }
            }
        }
        let mut sharing: Vec<Vec<usize>> = vec![Vec::new(); statements.len()];
        for indices in with_type.values().filter(|indices| indices.len() > 1) {
            for &index in indices {
                sharing[index].extend(indices);
            }
        }
        for (index, &statement) in statements.iter().enumerate() {
            match statement.kind() {
                Kind::ImportDeclaration => self.add_import(statement)?,
                Kind::ExportDeclaration => self.add_export(statement)?,
                Kind::EmptyStatement => {}
                Kind::NamespaceExportDeclaration => return None,
                Kind::ExportAssignment if statement.as_export_assignment().is_export_equals() => {
                    return None;
                }
                _ => {
                    let mut draft = self.drafted(statement, &with_type)?;
                    for &index in &sharing[index] {
                        draft.words.extend(&names[index]);
                    }
                    for &name in &names[index] {
                        if self.declared.last() != Some(&name) {
                            self.declared.push(name);
                        }
                        let part = self.draft(name);
                        part.is_declared = true;
                        part.text.push_str(&draft.text);
                        part.words.extend(&draft.words);
                        part.shown.extend(&draft.shown);
                    }
                }
            }
        }
        Some(())
    }

    /// The text of `statement` without what depends on the rest of the file or on where the project is.
    fn drafted<'syntax>(
        &self,
        statement: P<'syntax, Node<'syntax>>,
        with_type: &FxHashMap<u32, Vec<usize>>,
    ) -> Option<Draft<'db>> {
        let mut draft = Draft { text: "\0".to_owned(), ..Default::default() };
        let mut numbers: Vec<u32> = Vec::new();
        let Range { mut start, end } = range_of(statement)?;
        for (range, mark) in self.printed.marks_in(&(start..end)) {
            draft.add_text(self.printed.text.get(start..range.start)?);
            start = range.end;
            match *mark {
                Mark::Module { name, file } => {
                    let module = self.program.get_source_file(file)?;
                    let lead = match name.strip_prefix('=') {
                        Some(name) => {
                            lead_to_export(self.program, Some(module), Some(name_of(name)))
                        }
                        None if name.is_empty() => Lead::Any,
                        None => Lead::Declaration(name_of(name)),
                    };
                    draft.shown.insert((module, lead));
                    let file = relative_name(self.program, self.root, file);
                    write_module_mark(&mut draft.text, name, &file);
                }
                Mark::Type(number) => {
                    let is_shared = with_type.get(&number).is_some_and(|indices| indices.len() > 1);
                    let position = numbers.iter().position(|&known| known == number);
                    let position = position.unwrap_or_else(|| {
                        numbers.push(number);
                        numbers.len() - 1
                    });
                    let _ = write!(draft.text, "/*#{position} {is_shared}*/");
                }
            }
        }
        draft.add_text(self.printed.text.get(start..end)?);
        let text = self.text_of(statement)?;
        if text.contains("import") || text.contains("require") {
            self.add_unmarked_modules(statement, &mut draft)?;
        }
        Some(draft)
    }

    /// The modules of `import name = require()`, and of the import types that were written in the source, which have no
    /// mark.
    fn add_unmarked_modules<'syntax>(
        &self,
        node: P<'syntax, Node<'syntax>>,
        draft: &mut Draft<'db>,
    ) -> Option<()> {
        if ast::is_external_module_reference(node) {
            let specifier = specifier_text(node.expression()?)?;
            let target = self.targets.get(specifier)?;
            draft.text.extend(["\0", specifier, "=", &self.name_of_target(target)]);
            draft.shown.extend(target.module.map(|module| (module, Lead::Any)));
        }
        if ast::is_import_type_node(node) {
            let import = node.as_import_type_node();
            let argument = import.argument();
            let specifier = ast::is_literal_type_node(argument)
                .then(|| argument.as_literal_type_node().literal)
                .and_then(specifier_text);
            if let Some((specifier, target)) =
                specifier.and_then(|specifier| self.targets.get_key_value(specifier))
            {
                let lead = lead_to_export(self.program, target.module, qualifier_name(import));
                draft.text.extend(["\0", specifier, "=", &self.name_of_target(target)]);
                draft.shown.extend(target.module.map(|module| (module, lead)));
            } else {
                let marks = self.printed.marks_in(&range_of(argument)?);
                if !marks.iter().any(|(_, mark)| matches!(mark, Mark::Module { .. })) {
                    return None;
                }
            }
        }
        let mut is_known = true;
        node.for_each_child(&mut |child| {
            is_known = self.add_unmarked_modules(child, draft).is_some();
            !is_known
        });
        is_known.then_some(())
    }

    fn name_of_target(&self, target: &Target<'db>) -> String {
        relative_name(self.program, self.root, target.file_name)
    }

    fn add_import<'syntax>(&mut self, statement: P<'syntax, Node<'syntax>>) -> Option<()> {
        let import = statement.as_import_declaration();
        let Some(clause) = import.import_clause() else { return Some(()) };
        let specifier = specifier_text(import.module_specifier())?;
        let target = *self.targets.get(specifier)?;
        let module = target.module;
        let attributes = import.attributes().and_then(|node| self.text_of(node));
        let clause_data = clause.as_import_clause();
        let from = format!(
            "\0{:?} {specifier}={} {attributes:?}",
            clause_data.phase_modifier(),
            self.name_of_target(&target)
        );
        let program = self.program;
        let mut add =
            |local: P<'syntax, Node<'syntax>>, imported: Option<&str>, is_type_only: bool| {
                let draft = self.draft(name_of(local.text()));
                let _ = write!(draft.text, "{from} {imported:?} {is_type_only}");
                let lead = lead_to_export(program, module, imported.map(name_of));
                draft.shown.extend(module.map(|module| (module, lead)));
            };
        if let Some(name) = clause_data.name() {
            add(name, Some("default"), false);
        }
        match clause_data.named_bindings() {
            Some(bindings) if ast::is_namespace_import(bindings) => {
                add(bindings.name()?, None, false);
            }
            Some(bindings) => {
                for &element in bindings.as_named_imports().elements().nodes() {
                    let element = element.as_import_specifier();
                    let imported = element.property_name().unwrap_or(element.name());
                    add(element.name(), Some(imported.text()), element.is_type_only());
                }
            }
            None => {}
        }
        Some(())
    }

    fn add_export<'syntax>(&mut self, statement: P<'syntax, Node<'syntax>>) -> Option<()> {
        let export = statement.as_export_declaration();
        let attributes = export.attributes().and_then(|node| self.text_of(node));
        let target = match export.module_specifier() {
            Some(specifier) => {
                let specifier = specifier_text(specifier)?;
                Some((specifier, *self.targets.get(specifier)?))
            }
            None => None,
        };
        let module = target.and_then(|(_, target)| target.module);
        let from = target
            .map(|(specifier, target)| format!("{specifier}={}", self.name_of_target(&target)));
        let from = format!("\0export {} {from:?} {attributes:?}", export.is_type_only());
        let is_local = target.is_none();
        let program = self.program;
        match export.export_clause() {
            None => {
                self.draft(REST).text.push_str(&from);
                self.stars.extend(module);
            }
            Some(clause) if ast::is_namespace_export(clause) => {
                let draft = self.draft(name_of(clause.name()?.text()));
                draft.text.push_str(&from);
                draft.shown.extend(module.map(|module| (module, Lead::Any)));
            }
            Some(clause) => {
                for &element in clause.as_named_exports().elements().nodes() {
                    let element = element.as_export_specifier();
                    let name = element.property_name().unwrap_or(element.name()).text();
                    let draft = self.draft(name_of(element.name().text()));
                    let _ = write!(draft.text, "{from} {name} {}", element.is_type_only());
                    let lead = lead_to_export(program, module, Some(name_of(name)));
                    draft.shown.extend(module.map(|module| (module, lead)));
                    if is_local {
                        draft.words.insert(name_of(name));
                    }
                }
            }
        }
        Some(())
    }
}

/// `None` stands for all names of the module.
fn lead_to_export<'db>(
    program: &Program<'db>,
    module: Option<P<'db, SourceFile<'db>>>,
    name: Option<Name>,
) -> Lead {
    let name = name
        .filter(|&name| module.is_none_or(|module| !stands_for_all_names(program, module, name)));
    name.map_or(Lead::Any, Lead::Export)
}

/// Whether `name` can be the default export that Node makes of a whole `CommonJS` module.
pub(super) fn stands_for_all_names<'db>(
    program: &Program<'db>,
    module: P<'db, SourceFile<'db>>,
    name: Name,
) -> bool {
    let kind = program.options().get_emit_module_kind();
    name == name_of("default")
        && (ModuleKind::NODE16..=ModuleKind::NODE_NEXT).contains(&kind)
        && program.get_source_file_meta_data(module.path()).implied_node_format
            != ModuleKind::ES_NEXT
}

/// `None` if the specifier is not a string: any expression parses as one.
fn specifier_text<'db>(specifier: P<'db, Node<'db>>) -> Option<&'db str> {
    ast::is_string_literal_like(specifier).then(|| specifier.text())
}

/// Where `node` is in its text, with the comments before it.
fn range_of<'db>(node: P<'db, Node<'db>>) -> Option<Range<usize>> {
    let range = node.loc();
    Some(range.source_pos()? as usize..range.source_end()? as usize)
}

/// The names that `statement` declares at the top level of a module. `None` if it is of another kind.
pub(super) fn declared_names<'db>(statement: P<'db, Node<'db>>) -> Option<Vec<Name>> {
    fn add_bound<'db>(name: P<'db, Node<'db>>, names: &mut Vec<Name>) {
        if ast::is_binding_pattern(name) {
            for &element in name.as_binding_pattern().elements().nodes() {
                if let Some(name) = element.name() {
                    add_bound(name, names);
                }
            }
        } else {
            names.push(name_of(name.text()));
        }
    }
    let mut names = Vec::new();
    match statement.kind() {
        Kind::VariableStatement => {
            let list = statement.as_variable_statement().declaration_list;
            for &declaration in list.as_variable_declaration_list().declarations.nodes() {
                add_bound(declaration.name()?, &mut names);
            }
        }
        Kind::FunctionDeclaration
        | Kind::ClassDeclaration
        | Kind::InterfaceDeclaration
        | Kind::TypeAliasDeclaration
        | Kind::EnumDeclaration
        | Kind::ImportEqualsDeclaration => {
            names.extend(statement.name().map(|name| name_of(name.text())));
            if names.is_empty() || ast::has_syntactic_modifier(statement, ModifierFlags::Default) {
                names.push(name_of("default"));
            }
        }
        Kind::ModuleDeclaration
            if statement.name().is_some_and(ast::is_identifier)
                && !ast::is_global_scope_augmentation(statement) =>
        {
            names.push(name_of(statement.name()?.text()));
        }
        Kind::ExportAssignment if !statement.as_export_assignment().is_export_equals() => {
            names.push(name_of("default"));
        }
        _ => return None,
    }
    Some(names)
}

/// The first name after an import type: `A` of `import("./a").A.B`.
fn qualifier_name(import: &ast::ImportTypeNode) -> Option<Name> {
    let mut name = import.qualifier()?;
    while ast::is_qualified_name(name) {
        name = name.as_qualified_name().left;
    }
    Some(name_of(name.text()))
}

/// The names of `module` that `file` imports or exports. Its other names can only be seen through theirs.
pub(super) fn used_names<'db>(
    program: &Program<'db>,
    file: P<'db, SourceFile<'db>>,
    module: P<'db, SourceFile<'db>>,
) -> Names {
    let leads_to_module = |specifier: P<'db, Node<'db>>| {
        if !ast::is_string_literal_like(specifier) {
            return false;
        }
        program
            .get_resolved_module_from_module_specifier(file, specifier)
            .and_then(|resolved| module_file(program, resolved.resolved_file_name))
            == Some(module)
    };
    // `require` of a script, and the declarations that a file adds to a module.
    if file.is_js() || file.module_augmentations().iter().any(|&name| leads_to_module(name)) {
        return Names::All;
    }
    let mut names = FxHashSet::default();
    let mut is_imported = false;
    for &specifier in file.imports() {
        if leads_to_module(specifier) {
            is_imported = true;
            match names_of_import(specifier) {
                Some(imported) => names.extend(imported),
                None => return Names::All,
            }
        }
    }
    if !is_imported || names.iter().any(|&name| stands_for_all_names(program, module, name)) {
        return Names::All;
    }
    Names::These(names)
}

/// The names that the import or export with the module specifier `specifier` takes from the module. `None` stands for all.
fn names_of_import<'db>(specifier: P<'db, Node<'db>>) -> Option<Vec<Name>> {
    let statement = specifier.parent()?;
    let mut names = Vec::new();
    match statement.kind() {
        Kind::ImportDeclaration => {
            let Some(clause) = statement.as_import_declaration().import_clause() else {
                return Some(names);
            };
            let clause = clause.as_import_clause();
            names.extend(clause.name().map(|_| name_of("default")));
            if let Some(bindings) = clause.named_bindings() {
                if ast::is_namespace_import(bindings) {
                    return None;
                }
                names.extend(bindings.as_named_imports().elements().nodes().iter().map(
                    |element| {
                        let element = element.as_import_specifier();
                        name_of(element.property_name().unwrap_or(element.name()).text())
                    },
                ));
            }
        }
        Kind::ExportDeclaration => {
            let clause = statement.as_export_declaration().export_clause()?;
            if ast::is_namespace_export(clause) {
                return None;
            }
            names.extend(clause.as_named_exports().elements().nodes().iter().map(|element| {
                let element = element.as_export_specifier();
                name_of(element.property_name().unwrap_or(element.name()).text())
            }));
        }
        Kind::LiteralType => {
            let import = statement.parent().filter(|&node| ast::is_import_type_node(node))?;
            names.push(qualifier_name(import.as_import_type_node())?);
        }
        _ => return None,
    }
    // `import {} from` is an error if the file is not a module.
    (!names.is_empty()).then_some(names)
}

/// Whether `block`, a namespace or a `declare module`, gives another name to something, which can be of another module: what
/// is added to that name is added there.
pub(super) fn has_alias<'db>(block: P<'db, Node<'db>>) -> bool {
    block.body().is_some_and(|body| {
        if ast::is_module_declaration(body) {
            return has_alias(body);
        }
        body.statements().iter().any(|&statement| match statement.kind() {
            Kind::ImportEqualsDeclaration | Kind::ExportDeclaration | Kind::ExportAssignment => {
                true
            }
            Kind::ModuleDeclaration => has_alias(statement),
            _ => false,
        })
    })
}

/// Where `module` has the name from that it exports as `exported`: the module specifier, and the name there. `None` stands
/// for all names.
pub(super) fn names_from_others<'db>(
    module: P<'db, SourceFile<'db>>,
    exported: Option<Name>,
) -> Vec<(P<'db, Node<'db>>, Option<Name>)> {
    let is_exported = |name: &str| exported.is_none_or(|exported| exported == name_of(name));
    let text_of = |name: P<'db, Node<'db>>| Some(name_of(name.text()));
    // The names in the module that stand for the export. `None` is one that can stand for any import.
    let mut locals: Vec<Option<Name>> = Vec::new();
    for &statement in module.statements().nodes() {
        match statement.kind() {
            Kind::ExportDeclaration => {
                let export = statement.as_export_declaration();
                let clause = export.export_clause().filter(|&clause| ast::is_named_exports(clause));
                let Some(clause) = clause.filter(|_| export.module_specifier().is_none()) else {
                    continue;
                };
                for &element in clause.as_named_exports().elements().nodes() {
                    let element = element.as_export_specifier();
                    if is_exported(element.name().text()) {
                        locals.push(text_of(element.property_name().unwrap_or(element.name())));
                    }
                }
            }
            Kind::ExportAssignment
                if statement.as_export_assignment().is_export_equals()
                    || is_exported("default") =>
            {
                locals.push(None);
            }
            Kind::ImportEqualsDeclaration => locals.push(None),
            _ => {}
        }
    }
    let is_namespace_with_alias = |&statement: &P<'db, Node<'db>>| {
        ast::is_module_declaration(statement)
            && statement
                .name()
                .is_some_and(|name| is_exported(name.text()) || locals.contains(&text_of(name)))
            && has_alias(statement)
    };
    let is_any = module.is_js()
        || locals.contains(&None)
        || module.statements().nodes().iter().any(is_namespace_with_alias);
    let is_local = |name: P<'db, Node<'db>>| is_any || locals.contains(&text_of(name));

    let mut found = Vec::new();
    for &specifier in module.imports() {
        let Some(statement) = specifier.parent() else { continue };
        match statement.kind() {
            Kind::ExportDeclaration => match statement.as_export_declaration().export_clause() {
                None => found.push((specifier, exported)),
                Some(clause) if ast::is_namespace_export(clause) => {
                    if clause.name().is_some_and(|name| is_exported(name.text())) {
                        found.push((specifier, None));
                    }
                }
                Some(clause) => {
                    for &element in clause.as_named_exports().elements().nodes() {
                        let element = element.as_export_specifier();
                        if is_exported(element.name().text()) {
                            let name = element.property_name().unwrap_or(element.name());
                            found.push((specifier, text_of(name)));
                        }
                    }
                }
            },
            Kind::ImportDeclaration => {
                let Some(clause) = statement.as_import_declaration().import_clause() else {
                    continue;
                };
                let clause = clause.as_import_clause();
                if clause.name().is_some_and(is_local) {
                    found.push((specifier, Some(name_of("default"))));
                }
                match clause.named_bindings() {
                    Some(bindings) if ast::is_namespace_import(bindings) => {
                        if bindings.name().is_some_and(is_local) {
                            found.push((specifier, None));
                        }
                    }
                    Some(bindings) => {
                        for &element in bindings.as_named_imports().elements().nodes() {
                            let element = element.as_import_specifier();
                            if is_local(element.name()) {
                                let name = element.property_name().unwrap_or(element.name());
                                found.push((specifier, text_of(name)));
                            }
                        }
                    }
                    None => {}
                }
            }
            _ if is_any => found.push((specifier, None)),
            _ => {}
        }
    }
    found
}
