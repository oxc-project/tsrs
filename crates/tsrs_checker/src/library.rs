//! Standard library symbols shared by scoped project checkers.
//!
//! Binding a library can merge hundreds of declarations. The resulting
//! symbols, declarations and tables live in the file graph. Rebuilding them
//! for every edit keeps a copy of each in that graph until the session ends.
//! Keep one entry per session. A checker owns its mutable links and types.

use crate::{Checker, Program, SymbolLinkStore};
use rustc_hash::FxHashSet;
use std::cell::Cell;
use std::sync::{Arc, Mutex};
use tsrs_ast::{self as ast, SourceFile, Symbol, SymbolTable};
use tsrs_core::P;

type Sources<'db> = Vec<P<'db, SourceFile<'db>>>;

#[derive(Default)]
pub struct LibraryBindings<'db> {
    last: Mutex<Option<(Sources<'db>, Box<Bindings<'db>>)>>,
}

pub type PublishedSymbols<'db> = Arc<FxHashSet<P<'db, Symbol<'db>>>>;

pub struct Bindings<'db> {
    pub published: PublishedSymbols<'db>,
    pub globals: P<'db, SymbolTable<'db>>,
    pub global_this: P<'db, Symbol<'db>>,
    pub undefined: P<'db, Symbol<'db>>,
    pub merged: SymbolLinkStore<'db, Cell<Option<P<'db, Symbol<'db>>>>>,
    pub created: u32,
}

pub enum GlobalScope<'a, 'db> {
    Build(Option<Pending<'a, 'db>>),
    Reuse(Box<Bindings<'db>>),
}

pub struct Pending<'a, 'db> {
    owner: &'a LibraryBindings<'db>,
    sources: Sources<'db>,
}

impl<'a, 'db> GlobalScope<'a, 'db> {
    pub fn prepare(owner: Option<&'a LibraryBindings<'db>>, program: &dyn Program<'db>) -> Self {
        let Some(owner) = owner else { return Self::Build(None) };
        let Some(sources) = library_sources(program) else { return Self::Build(None) };
        if let Some((files, saved)) = &*owner.last.lock().unwrap()
            && *files == sources
        {
            // Copy the links while holding the lock. Later resolutions in
            // either checker must never change another checker's map.
            return Self::Reuse(Box::new(Bindings {
                published: Arc::clone(&saved.published),
                globals: saved.globals,
                global_this: saved.global_this,
                undefined: saved.undefined,
                merged: saved.merged.fork(),
                created: saved.created,
            }));
        }

        // Only compare file contents on a miss. A hit requires the exact
        // same bound files in declaration order, including augmentations.
        if sources.iter().all(|&source| program.is_bundled_library(source)) {
            Self::Build(Some(Pending { owner, sources }))
        } else {
            Self::Build(None)
        }
    }
}

// An external module can be edited independently unless it contributes
// global names. Module resolution, user declarations and UMD exports all
// need the regular per-program merge. Only library `declare global` blocks
// can extend this table. No later module augmentation may write to it.
fn library_sources<'db>(program: &dyn Program<'db>) -> Option<Sources<'db>> {
    let mut sources = Vec::new();
    for &file in program.source_files() {
        if file.global_exports().is_some() || !file.pattern_ambient_modules().is_empty() {
            return None;
        }
        let augmentations = file.module_augmentations();
        if augmentations.is_empty() && ast::is_external_or_common_js_module(file) {
            continue;
        }
        if !file.is_declaration_file()
            || !program.is_source_file_default_library(file.path())
            || augmentations
                .iter()
                .any(|node| !ast::is_global_scope_augmentation(node.parent().unwrap()))
        {
            return None;
        }
        sources.push(file);
    }
    (!sources.is_empty()).then_some(sources)
}

impl<'db> Pending<'_, 'db> {
    pub fn publish(self, checker: &mut Checker<'db, '_>, created: u32) {
        // Transient merge targets normally belong to just one checker.
        // Once published, even the checker that built them must copy before
        // a later merge (for example, a computed member with the same name).
        let published: PublishedSymbols = Arc::new(
            checker
                .merged_symbols
                .slots()
                .filter_map(Cell::get)
                .chain([checker.global_this_symbol, checker.undefined_symbol])
                .collect(),
        );
        checker.published_library_symbols = Some(Arc::clone(&published));
        let bindings = Box::new(Bindings {
            published,
            globals: checker.globals,
            global_this: checker.global_this_symbol,
            undefined: checker.undefined_symbol,
            merged: checker.merged_symbols.fork(),
            created,
        });
        *self.owner.last.lock().unwrap() = Some((self.sources, bindings));
    }
}
