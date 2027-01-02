//! Which files a change can affect: the changed files, and the files that use a name that looks different now.
//!
//! Whether a name looks different is decided from the [`Shape`] of its module: it does if what the module declares for it
//! has another hash, or leads to a name that looks different. So a change stops at a file that only uses it, where `tsc`
//! goes on to every file that leads there. Three kinds of declarations reach files without a reference to them:
//!
//! - Global declarations reach every file.
//! - The augmentation of a module changes how that module looks.
//! - An interface that several files declare is checked in one of them.

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{self as ast, Kind, Node, SourceFile, Symbol};
use tsrs_compiler::Program;
use tsrs_core::P;
use tsrs_core::tspath::Path;
use tsrs_incremental::snapshot::Snapshot;

use super::cache::Entry;
use super::parts::{
    Different, Name, Names, declared_names, is_in_order, name_of, stands_for_all_names, used_names,
};
use super::shape::{self, Shape, module_file};
use super::{OldState, ProgramFacts, ambient_module_names, declares_ambient_module, has_shape};

/// What a change since the old state affects.
#[derive(Default)]
pub(super) struct Affected {
    /// The files whose results can differ. `None` stands for every file.
    pub(super) files: Option<FxHashSet<Path>>,
    /// The shapes that were needed to tell.
    pub(super) shapes: FxHashMap<P<SourceFile>, Shape>,
}

impl Affected {
    pub(super) fn contains(&self, path: &Path) -> bool {
        self.files.as_ref().is_none_or(|files| files.contains(path))
    }
}

/// `circular` has the files with an error about a declaration that refers to itself.
pub(super) fn affected_files(
    program: &'static Program,
    root: &str,
    old: &OldState,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
    circular: &FxHashSet<Path>,
) -> Affected {
    let mut shapes = FxHashMap::default();
    let files = reached_files(program, root, old, snapshot, facts, circular, &mut shapes);
    Affected { files, shapes }
}

/// [`Affected::files`]. Adds the shapes that it computes to `shapes`.
fn reached_files(
    program: &'static Program,
    root: &str,
    old: &OldState,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
    circular: &FxHashSet<Path>,
    shapes: &mut FxHashMap<P<SourceFile>, Shape>,
) -> Option<FxHashSet<Path>> {
    let old_snapshot: &Snapshot = &old.program.snapshot;
    if tsrs_incremental::global_file_order_changed(old_snapshot, snapshot) {
        return None;
    }
    let source_file = |path: &Path| program.get_source_file_by_path(path);
    let shapes_of = |files: Vec<P<SourceFile>>| shape::shapes(program, root, files);
    // The names of a file that look different, given those of other files.
    let different_names = |file: P<SourceFile>,
                           different: &Different,
                           shapes: &FxHashMap<P<SourceFile>, Shape>| {
        shapes.get(&file).map_or(Names::All, |shape| {
            let info = old_snapshot.file_infos.load(file.path());
            let is_same_text = info.is_some_and(|info| info.signature == shape.signature);
            let names =
                shape.different_names(is_same_text, old.parts.get(file.path()), different, shapes);
            let is_different = !names.is_empty() || snapshot.changed_files_set.has(file.path());
            // Where a circle is cut depends on what the checker did before, and no text shows it.
            if is_different && circular.contains(file.path()) { Names::All } else { names }
        })
    };

    // New files, and files with other references, too. So a file that does not refer to a deleted file any more has a new
    // signature if that shows.
    let mut changed: FxHashSet<Path> = snapshot.changed_files_set.keys().into_iter().collect();
    shapes.extend(shapes_of(
        sorted(changed.iter().filter_map(source_file).collect())
            .into_iter()
            .filter(|&file| has_shape(file) && facts.is_visible(file))
            .collect(),
    ));
    let mut different = Different::default();
    // The files with names that look different, which are still to follow.
    let mut next: Vec<(Path, Names)> = changed
        .iter()
        .map(|path| {
            let names = source_file(path)
                .map_or(Names::All, |file| different_names(file, &different, shapes));
            (path.clone(), names)
        })
        .collect();
    for &file in program.get_source_files() {
        if old_snapshot.file_infos.load(file.path()).is_some()
            && facts.outside.get(&file) != old.outside.get(file.path())
        {
            next.push((file.path().clone(), Names::All));
            changed.insert(file.path().clone());
        }
    }
    if old_snapshot.file_order != snapshot.file_order {
        let deleted = old_snapshot.file_order.iter().filter(|path| source_file(path).is_none());
        next.extend(deleted.map(|path| (path.clone(), Names::All)));
    }
    let keeps_order = old_snapshot.file_order == snapshot.file_order
        || is_in_order(&old_snapshot.file_order, &snapshot.file_order);
    if !keeps_order {
        let reordered = reordered_modules(program, facts, &old_snapshot.file_order)?;
        next.extend(reordered.into_iter().map(|path| (path.clone(), Names::All)));
    }

    // The modules that a file adds to can change without a change of the file.
    for file in program.get_source_files() {
        let Some(reached) = facts.reach.get(file.path()) else { continue };
        if let Some(old_reached) = old.reach.get(file.path()).filter(|&old| old != reached) {
            if old_reached.is_empty() || reached.is_empty() {
                return None;
            }
            next.extend(old_reached.iter().chain(reached).map(|path| (path.clone(), Names::All)));
        }
    }

    let mut affected = changed.clone();
    // The files whose shape tells what looks different in them.
    let mut referring: Vec<P<SourceFile>> = Vec::new();
    let mut deleted: FxHashSet<Path> = FxHashSet::default();
    let augmentations = Augmentations::new(program, facts);
    while !next.is_empty() {
        for (path, names) in std::mem::take(&mut next) {
            if names.is_empty() {
                continue;
            }
            let file = source_file(&path);
            let names = match file {
                Some(file) => {
                    different.entry(file).or_insert(Names::These(FxHashSet::default())).add(names)
                }
                None if deleted.insert(path.clone()) => names,
                None => continue,
            };
            if names.is_empty() {
                continue;
            }
            // Only some names: what the file adds to other files is the same, and leads to nothing that is different.
            let is_whole = names == Names::All;
            let affects_global_scope = is_whole
                && [old_snapshot, snapshot].iter().any(|snapshot| {
                    snapshot.file_infos.load(&path).is_some_and(|info| info.affects_global_scope)
                });
            let reach = [&old.reach, &facts.reach].map(|reach| reach.get(&path));
            let is_same_module =
                file.is_some_and(ast::is_external_or_common_js_module) && !changed.contains(&path);
            if affects_global_scope && !is_same_module || reach.contains(&Some(&Vec::new())) {
                return None;
            }
            if is_whole && !is_same_module {
                let reached = reach.into_iter().flatten().flatten();
                next.extend(reached.map(|path| (path.clone(), Names::All)));
            }
            let has_ambient_modules =
                old.ambient.contains(&path) || file.is_some_and(declares_ambient_module);
            if has_ambient_modules {
                return None;
            }
            for effect in augmentations.that_name(file, &names) {
                match effect {
                    Effect::EveryFile => return None,
                    Effect::Modules(modules) => {
                        next.extend(modules.iter().map(|path| (path.clone(), Names::All)));
                    }
                }
            }

            for path in facts.referring_files(&snapshot.referenced_map, &path) {
                let referring_file = source_file(&path);
                let uses_names = match (referring_file, file) {
                    (Some(referring), Some(file)) => {
                        used_names(program, referring, file).has_one_of(&names)
                    }
                    _ => true,
                };
                if !uses_names {
                    continue;
                }
                match referring_file {
                    Some(file) if !facts.is_visible(file) => {}
                    // It names only global declarations.
                    Some(file) if file.is_declaration_file() && file.imports().is_empty() => {}
                    Some(file) if has_shape(file) => referring.push(file),
                    _ => next.push((path.clone(), Names::All)),
                }
                affected.insert(path);
            }
            affected.insert(path);
        }
        let referring = sorted(std::mem::take(&mut referring));
        let missing: Vec<P<SourceFile>> =
            referring.iter().copied().filter(|file| !shapes.contains_key(file)).collect();
        // To lint every file takes less time than to find out what more such a change affects. The checkers are new, so
        // a shape takes as long as to lint several files.
        let count = program.get_source_files().len();
        if affected.len() > count / 5 || shapes.len() + missing.len() > (count / 50).max(200) {
            return None;
        }
        let missing = shapes_of(missing);
        shapes.extend(missing);
        // Of all files that have been looked at: one can show a module that it does not refer to, and that looks
        // different only now.
        next.extend(shapes.keys().filter_map(|&file| {
            let names = different_names(file, &different, shapes);
            let is_new = different.get(&file).is_none_or(|known| !known.has_all_of(&names));
            (is_new && !names.is_empty()).then(|| (file.path().clone(), names))
        }));
        next.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    }

    // The types of a union without names are in the order of the files that they are declared in. A type error can be
    // about the first one, without the others.
    if !keeps_order {
        let shows_order = |entry: &Entry| {
            entry.frames.iter().any(|frame| !frame.is_rule_report() || frame.shows_union())
        };
        affected.extend(
            old.entries
                .iter()
                .filter(|(_, entry)| shows_order(entry))
                .map(|(path, _)| path.clone()),
        );
    }

    // An error of an interface that several files declare is reported in one of them. Which one depends on the order that
    // the files are checked in, and so on the files and on how long they are.
    if old_snapshot.file_order != snapshot.file_order
        || old_snapshot.canonical_check_signature.get() != snapshot.canonical_check_signature.get()
    {
        let augmented: FxHashSet<&Path> = facts
            .augmented
            .iter()
            .flat_map(|(path, to)| to.files.iter().chain([path]))
            .chain(facts.reach.keys())
            .collect();
        let shares_interface = |path: &Path| {
            snapshot.file_infos.load(path).is_some_and(|info| {
                info.declares_interface != Some(false)
                    && (info.affects_global_scope
                        || augmented.contains(path)
                        || source_file(path).is_some_and(declares_ambient_module))
            })
        };
        affected.extend(snapshot.file_order.iter().filter(|path| shares_interface(path)).cloned());
    }
    Some(affected)
}

/// The modules that several files augment, if the relative order of those files changed. The overloads of the last file
/// come first, and the references of the files that use the module stay the same. `None` stands for every file: the order
/// changed for an ambient module.
fn reordered_modules<'a>(
    program: &Program,
    facts: &'a ProgramFacts,
    old_order: &[Path],
) -> Option<Vec<&'a Path>> {
    /// A target that declarations from several files are merged into.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum Merged<'a> {
        Ambient(&'a str),
        /// Any module: an ambient one can export from another, and an alias leads to one.
        AugmentedAny,
        Augmented(&'a Path),
    }

    let old_indexes: FxHashMap<&Path, usize> =
        old_order.iter().enumerate().map(|(index, path)| (path, index)).collect();
    // The highest old index of the files so far.
    let mut last_indexes: FxHashMap<Merged<'_>, usize> = FxHashMap::default();
    let mut reordered = Vec::new();
    for &file in program.get_source_files() {
        let Some(&index) = old_indexes.get(file.path()) else { continue };
        let ambient = ambient_module_names(file)
            .flat_map(|name| facts.ambient_modules.overlapping(name))
            .map(Merged::Ambient);
        let augmented = facts.augmented.get(file.path());
        let merged = ambient
            .chain(
                augmented
                    .filter(|to| to.has_ambient || facts.adds_alias)
                    .map(|_| Merged::AugmentedAny),
            )
            .chain(augmented.iter().flat_map(|to| &to.files).map(Merged::Augmented));
        for merged in merged {
            let last = last_indexes.entry(merged).or_insert(index);
            if *last <= index {
                *last = index;
            } else if let Merged::Augmented(path) = merged {
                reordered.push(path);
            } else {
                return None;
            }
        }
    }
    Some(reordered)
}

fn sorted(mut files: Vec<P<SourceFile>>) -> Vec<P<SourceFile>> {
    files.sort_unstable_by(|a, b| a.path().cmp(b.path()));
    files.dedup();
    files
}

/// What the augmentations of the program change when a module that they name looks different.
struct Augmentations<'a> {
    by_module: FxHashMap<P<SourceFile>, Vec<(Names, Effect<'a>)>>,
}

#[derive(Clone, Copy)]
enum Effect<'a> {
    EveryFile,
    Modules(&'a [Path]),
}

impl<'a> Augmentations<'a> {
    fn new(program: &Program, facts: &'a ProgramFacts) -> Augmentations<'a> {
        let mut augmentations = Augmentations { by_module: FxHashMap::default() };
        for &file in program.get_source_files() {
            let (global, others): (Vec<P<Node>>, Vec<P<Node>>) = file
                .module_augmentations()
                .iter()
                .filter_map(|name| name.parent())
                .partition(|&block| ast::is_global_scope_augmentation(block));
            // An empty list stands for every file.
            let of_others = match facts.reach.get(file.path()) {
                Some(modules) if !modules.is_empty() => Effect::Modules(modules),
                _ => Effect::EveryFile,
            };
            for (blocks, effect) in [(global, Effect::EveryFile), (others, of_others)] {
                if blocks.is_empty() {
                    continue;
                }
                let mut names = Named::new(program, file);
                for block in blocks {
                    names.visit_block(block);
                }
                #[expect(
                    clippy::iter_over_hash_type,
                    reason = "adds one effect to the list of each module"
                )]
                for (module, names) in names.modules {
                    augmentations.by_module.entry(module).or_default().push((names, effect));
                }
            }
        }
        augmentations
    }

    fn that_name(
        &self,
        file: Option<P<SourceFile>>,
        different: &Names,
    ) -> impl Iterator<Item = Effect<'a>> {
        file.and_then(|file| self.by_module.get(&file))
            .into_iter()
            .flatten()
            .filter(|(names, _)| names.has_one_of(different))
            .map(|(_, effect)| effect)
            .copied()
    }
}

/// The names of modules that some declarations of a file depend on.
struct Named<'a> {
    program: &'a Program,
    file: P<SourceFile>,
    /// The module that the current block adds to. Its names are in scope there, and what the block declares is added to
    /// what the module has under the same name, which can be of another module.
    augmented: Option<P<SourceFile>>,
    /// With the file itself, whose declarations another file can add to.
    modules: FxHashMap<P<SourceFile>, Names>,
    seen: FxHashSet<P<Symbol>>,
}

impl Named<'_> {
    fn new(program: &Program, file: P<SourceFile>) -> Named<'_> {
        Named {
            program,
            file,
            augmented: None,
            modules: FxHashMap::default(),
            seen: FxHashSet::default(),
        }
    }

    /// `block` is a `declare global` or a `declare module`.
    fn visit_block(&mut self, block: P<Node>) {
        let specifier = block.name().filter(|&name| ast::is_string_literal(name));
        self.augmented = specifier.and_then(|specifier| self.resolve(specifier));
        if let Some(module) = self.augmented {
            let statements = block.body().into_iter().flat_map(|body| body.statements());
            for name in statements.filter_map(|&statement| declared_names(statement)).flatten() {
                self.add(module, Some(name));
            }
        }
        self.visit(block);
        self.augmented = None;
    }

    fn visit(&mut self, node: P<Node>) {
        if ast::is_import_type_node(node) {
            let argument = node.as_import_type_node().argument;
            let is_literal = ast::is_literal_type_node(argument);
            self.add_module(is_literal.then(|| argument.as_literal_type_node().literal), None);
        }
        if ast::is_identifier(node) {
            if let Some(module) = self.augmented {
                self.add(module, Some(name_of(node.text())));
            }
            match self.file.locals() {
                Some(locals) => {
                    if let Some(symbol) = locals.get().get(node.text()) {
                        self.follow(symbol);
                    }
                }
                None => self.add(self.file, None),
            }
        }
        node.for_each_child(&mut |child| {
            self.visit(child);
            false
        });
    }

    fn follow(&mut self, symbol: P<Symbol>) {
        if !self.seen.insert(symbol) {
            return;
        }
        for &declaration in symbol.declarations() {
            match declaration.kind() {
                Kind::ImportClause | Kind::ImportSpecifier | Kind::NamespaceImport => {
                    let import = ast::find_ancestor(declaration, ast::is_import_declaration);
                    let name = match declaration.kind() {
                        Kind::ImportClause => Some("default"),
                        Kind::ImportSpecifier => {
                            let import = declaration.as_import_specifier();
                            Some(import.property_name().unwrap_or(import.name()).text())
                        }
                        _ => None,
                    };
                    let specifier = import.and_then(|import| import.module_specifier());
                    self.add_module(specifier, name.map(name_of));
                }
                kind => {
                    self.add(self.file, Some(name_of(symbol.name())));
                    if matches!(kind, Kind::InterfaceDeclaration | Kind::TypeAliasDeclaration) {
                        let augmented = self.augmented.take();
                        self.visit(declaration);
                        self.augmented = augmented;
                    }
                }
            }
        }
    }

    /// `None` stands for all names.
    fn add(&mut self, module: P<SourceFile>, name: Option<Name>) {
        let names = name.map_or(Names::All, |name| Names::These(FxHashSet::from_iter([name])));
        self.modules.entry(module).or_insert(Names::These(FxHashSet::default())).add(names);
    }

    fn add_module(&mut self, specifier: Option<P<Node>>, name: Option<Name>) {
        let Some(specifier) = specifier.filter(|&node| ast::is_string_literal_like(node)) else {
            self.add(self.file, None);
            return;
        };
        if let Some(module) = self.resolve(specifier) {
            self.add(
                module,
                name.filter(|&name| !stands_for_all_names(self.program, module, name)),
            );
        }
    }

    fn resolve(&self, specifier: P<Node>) -> Option<P<SourceFile>> {
        let module = self.program.get_resolved_module_from_module_specifier(self.file, specifier);
        module_file(self.program, module?.resolved_file_name)
    }
}
