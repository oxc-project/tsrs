//! Which files a change can affect: the changed files, and the files that refer to one that looks different now.
//!
//! Whether a file looks different is decided from its [`Shape`]: it does if its signature is another one, or if it shows a
//! module that looks different. So a change stops at a file that only uses it, where `tsc` goes on to every file that
//! leads there. Three kinds of declarations reach files without a reference to them:
//!
//! - Global declarations reach every file.
//! - The augmentation of a module changes how that module looks.
//! - An interface that several files declare is checked in one of them.

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{self as ast, Kind, Node, SourceFile, Symbol};
use tsrs_compiler::Program;
use tsrs_core::P;
use tsrs_core::tspath::Path;
use tsrs_incremental::snapshot::Snapshot;

use super::shape::{self, Shape, module_file};
use super::{OldState, ProgramFacts, has_shape};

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

/// The files that look different, as far as the walk has come.
#[derive(Default)]
struct Different {
    paths: FxHashSet<Path>,
    files: FxHashSet<P<SourceFile>>,
}

pub(super) fn affected_files(
    program: &'static Program,
    root: &str,
    old: &OldState,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
) -> Affected {
    let mut shapes = FxHashMap::default();
    let files = reached_files(program, root, old, snapshot, facts, &mut shapes);
    Affected { files, shapes }
}

/// [`Affected::files`]. Adds the shapes that it computes to `shapes`.
fn reached_files(
    program: &'static Program,
    root: &str,
    old: &OldState,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
    shapes: &mut FxHashMap<P<SourceFile>, Shape>,
) -> Option<FxHashSet<Path>> {
    let old_snapshot: &Snapshot = &old.program.snapshot;
    if tsrs_incremental::global_file_order_changed(old_snapshot, snapshot) {
        return None;
    }
    let source_file = |path: &Path| program.get_source_file_by_path(path);
    let shapes_of = |files: Vec<P<SourceFile>>| shape::shapes(program, root, files);
    let has_old_signature = |file: P<SourceFile>, shape: &Shape| {
        let info = old_snapshot.file_infos.load(file.path());
        info.is_some_and(|info| info.signature == shape.signature)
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
    // The files that look different, of which the references are still to follow.
    let mut next: Vec<Path> = changed
        .iter()
        .filter(|&path| {
            source_file(path).is_none_or(|file| {
                shapes.get(&file).is_none_or(|shape| !has_old_signature(file, shape))
            })
        })
        .cloned()
        .collect();
    for &file in program.get_source_files() {
        if old_snapshot.file_infos.load(file.path()).is_some()
            && facts.outside.get(&file) != old.outside.get(file.path())
        {
            next.push(file.path().clone());
            changed.insert(file.path().clone());
        }
    }
    if old_snapshot.file_order != snapshot.file_order {
        let deleted = old_snapshot.file_order.iter().filter(|path| source_file(path).is_none());
        next.extend(deleted.cloned());
    }

    let mut affected = changed.clone();
    let mut different = Different::default();
    let augmentations = Augmentations::new(program, facts);
    while !next.is_empty() {
        // The files whose shape tells whether they look different.
        let mut referring: Vec<P<SourceFile>> = Vec::new();
        for path in std::mem::take(&mut next) {
            if !different.paths.insert(path.clone()) {
                continue;
            }
            let affects_global_scope = [old_snapshot, snapshot].iter().any(|snapshot| {
                snapshot.file_infos.load(&path).is_some_and(|info| info.affects_global_scope)
            });
            let reach = [&old.reach, &facts.reach].map(|reach| reach.get(&path));
            let file = source_file(&path);
            let is_same_module =
                file.is_some_and(ast::is_external_or_common_js_module) && !changed.contains(&path);
            if old.far_reaching.contains(&path)
                || affects_global_scope && !is_same_module
                || reach.contains(&Some(&Vec::new()))
            {
                return None;
            }
            if !is_same_module {
                next.extend(reach.into_iter().flatten().flatten().cloned());
            }
            different.files.extend(file);
            let has_ambient_modules =
                file.is_none_or(|file| !file.ambient_module_names().is_empty());
            for effect in augmentations.that_name(file, has_ambient_modules) {
                match effect {
                    Effect::EveryFile => return None,
                    Effect::Modules(modules) => next.extend(modules.iter().cloned()),
                }
            }

            for path in facts.referring_files(&snapshot.referenced_map, &path) {
                match source_file(&path) {
                    Some(file) if !facts.is_visible(file) => {}
                    // It names only global declarations.
                    Some(file) if file.is_declaration_file() && file.imports().is_empty() => {}
                    Some(file) if has_shape(file) && !has_ambient_modules => referring.push(file),
                    _ => next.push(path.clone()),
                }
                affected.insert(path);
            }
            affected.insert(path);
        }
        referring.retain(|file| !different.files.contains(file));
        let referring = sorted(referring);
        let missing = referring.iter().copied().filter(|file| !shapes.contains_key(file));
        let missing = shapes_of(missing.collect());
        shapes.extend(missing);
        next.extend(referring.into_iter().filter_map(|file| {
            let is_same = shapes.get(&file).is_some_and(|shape| {
                has_old_signature(file, shape)
                    && shape.shown.as_ref().is_some_and(|shown| shown.is_disjoint(&different.files))
            });
            (!is_same).then(|| file.path().clone())
        }));
    }

    // An error of an interface that several files declare is reported in one of them. Which one depends on the order that
    // the files are checked in, and so on the files and on how long they are.
    if old_snapshot.file_order != snapshot.file_order
        || old_snapshot.canonical_check_signature.get() != snapshot.canonical_check_signature.get()
    {
        let augmented: FxHashSet<&Path> =
            facts.reach.iter().flat_map(|(path, targets)| targets.iter().chain([path])).collect();
        let shares_interface = |path: &Path| {
            snapshot.file_infos.load(path).is_some_and(|info| {
                info.declares_interface != Some(false)
                    && (info.affects_global_scope
                        || augmented.contains(path)
                        || source_file(path)
                            .is_some_and(|file| !file.ambient_module_names().is_empty()))
            })
        };
        affected.extend(snapshot.file_order.iter().filter(|path| shares_interface(path)).cloned());
    }
    Some(affected)
}

fn sorted(mut files: Vec<P<SourceFile>>) -> Vec<P<SourceFile>> {
    files.sort_unstable_by(|a, b| a.path().cmp(b.path()));
    files.dedup();
    files
}

/// What the augmentations of the program change when a module that they name looks different.
struct Augmentations<'a> {
    by_module: FxHashMap<P<SourceFile>, Vec<Effect<'a>>>,
    /// Those that name an ambient module.
    of_ambient_modules: Vec<Effect<'a>>,
}

#[derive(Clone, Copy)]
enum Effect<'a> {
    EveryFile,
    Modules(&'a [Path]),
}

impl<'a> Augmentations<'a> {
    fn new(program: &Program, facts: &'a ProgramFacts) -> Augmentations<'a> {
        let mut augmentations =
            Augmentations { by_module: FxHashMap::default(), of_ambient_modules: Vec::new() };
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
                let mut names = Names::new(program, file);
                for block in blocks {
                    names.visit(block);
                }
                #[expect(
                    clippy::iter_over_hash_type,
                    reason = "adds one effect to the list of each module"
                )]
                for module in names.modules {
                    augmentations.by_module.entry(module).or_default().push(effect);
                }
                if names.has_ambient_module {
                    augmentations.of_ambient_modules.push(effect);
                }
            }
        }
        augmentations
    }

    fn that_name(
        &self,
        file: Option<P<SourceFile>>,
        has_ambient_modules: bool,
    ) -> impl Iterator<Item = Effect<'a>> {
        let of_ambient_modules =
            self.of_ambient_modules.iter().filter(move |_| has_ambient_modules);
        file.and_then(|file| self.by_module.get(&file))
            .into_iter()
            .flatten()
            .chain(of_ambient_modules)
            .copied()
    }
}

/// The modules that some declarations of a file depend on through the names in them.
struct Names<'a> {
    program: &'a Program,
    file: P<SourceFile>,
    /// With the file itself for a name that stands for more than a type that is written out.
    modules: FxHashSet<P<SourceFile>>,
    has_ambient_module: bool,
    seen: FxHashSet<P<Symbol>>,
}

impl Names<'_> {
    fn new(program: &Program, file: P<SourceFile>) -> Names<'_> {
        Names {
            program,
            file,
            modules: FxHashSet::default(),
            has_ambient_module: false,
            seen: FxHashSet::default(),
        }
    }

    fn visit(&mut self, node: P<Node>) {
        if ast::is_import_type_node(node) {
            let argument = node.as_import_type_node().argument;
            let is_literal = ast::is_literal_type_node(argument);
            self.add(is_literal.then(|| argument.as_literal_type_node().literal));
        }
        if ast::is_identifier(node) {
            match self.file.locals() {
                Some(locals) => {
                    if let Some(symbol) = locals.get().get(node.text()) {
                        self.follow(symbol);
                    }
                }
                None => {
                    self.modules.insert(self.file);
                }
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
                Kind::InterfaceDeclaration | Kind::TypeAliasDeclaration => self.visit(declaration),
                Kind::ImportClause | Kind::ImportSpecifier | Kind::NamespaceImport => {
                    let import = ast::find_ancestor(declaration, ast::is_import_declaration);
                    self.add(import.and_then(|import| import.module_specifier()));
                }
                _ => {
                    self.modules.insert(self.file);
                }
            }
        }
    }

    fn add(&mut self, specifier: Option<P<Node>>) {
        let Some(specifier) = specifier.filter(|&node| ast::is_string_literal_like(node)) else {
            self.modules.insert(self.file);
            return;
        };
        let module = self.program.get_resolved_module_from_module_specifier(self.file, specifier);
        match module.and_then(|module| module_file(self.program, module.resolved_file_name)) {
            Some(module) => {
                self.modules.insert(module);
            }
            None => self.has_ambient_module = true,
        }
    }
}

/// The files that reach more than a fifth of the program when they look different. To find what such a change affects
/// takes longer than to lint every file, so the next run does not try.
pub(super) fn far_reaching_files(
    program: &'static Program,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
    shapes: &FxHashMap<P<SourceFile>, Shape>,
) -> FxHashSet<Path> {
    let files = program.get_source_files();
    let index: FxHashMap<&Path, u32> =
        files.iter().enumerate().map(|(index, file)| (file.path(), index as u32)).collect();
    let references = &snapshot.referenced_map;
    // The files that refer to each file, and whether they look different when it does.
    let referring = |&file: &P<SourceFile>| -> Vec<(u32, bool)> {
        if !file.ambient_module_names().is_empty() {
            return Vec::new();
        }
        let shows = |other: P<SourceFile>| {
            facts.is_visible(other)
                && if has_shape(other) {
                    let shown = shapes.get(&other).and_then(|shape| shape.shown.as_ref());
                    shown.is_none_or(|shown| shown.contains(&file))
                } else {
                    !other.imports().is_empty()
                }
        };
        facts
            .referring_files(references, file.path())
            .iter()
            .filter_map(|path| index.get(path))
            .map(|&other| (other, shows(files[other as usize])))
            .collect()
    };
    let mut referring: Vec<Vec<(u32, bool)>> =
        tsrs_compiler::worker_pool().install(|| files.par_iter().map(referring).collect());
    let augmentations = Augmentations::new(program, facts);
    let mut far_reaching = vec![false; files.len()];
    for (index_of_file, &file) in files.iter().enumerate() {
        for effect in augmentations.that_name(Some(file), false) {
            match effect {
                Effect::EveryFile => far_reaching[index_of_file] = true,
                Effect::Modules(modules) => referring[index_of_file]
                    .extend(modules.iter().filter_map(|path| index.get(path)).map(|&i| (i, true))),
            }
        }
    }

    // The start of the last walk that came to a file.
    let mut last_start = vec![u32::MAX; files.len()];
    for start in 0..files.len() {
        let (mut queue, mut count) = (vec![start as u32], 0);
        last_start[start] = start as u32;
        while let Some(file) = queue.pop() {
            for &(other, looks_different) in &referring[file as usize] {
                if last_start[other as usize] != start as u32 {
                    last_start[other as usize] = start as u32;
                    count += 1;
                    if looks_different {
                        queue.push(other);
                    }
                }
            }
            if far_reaching[file as usize] || count > files.len() / 5 {
                far_reaching[start] = true;
                break;
            }
        }
    }
    let is_far_reaching = files.iter().zip(far_reaching).filter(|&(_, far_reaching)| far_reaching);
    is_far_reaching.map(|(file, _)| file.path().clone()).collect()
}
