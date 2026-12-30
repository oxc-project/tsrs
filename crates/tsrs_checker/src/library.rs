//! Standard library symbols shared by scoped project or watch checkers.
//!
//! Binding a library can merge hundreds of declarations. The resulting
//! symbols, declarations and tables live in the file graph. Rebuilding them
//! for every edit keeps a copy of each in that graph until the session ends.
//! Keep one entry per session. A checker owns its mutable links and types.

use crate::{Checker, Program, SymbolLinkStore};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tsrs_ast::{self as ast, SourceFile, Symbol, SymbolTable};
use tsrs_core::P;

type Sources<'db> = Vec<P<'db, SourceFile<'db>>>;

#[derive(Default)]
pub struct LibraryBindings<'db> {
    last: Mutex<Option<(Sources<'db>, Box<Bindings<'db>>)>>,
}

pub type PublishedSymbols<'db> = Arc<Published<'db>>;

// Store one bit per library file alongside the shared symbols. The flags
// describe semantic checks under one set of options. No checker links,
// diagnostics, or checker-owned types cross the publication boundary.
pub struct Published<'db> {
    symbols: FxHashSet<P<'db, Symbol<'db>>>,
    options: P<'db, crate::CompilerOptions>,
    clean: FxHashMap<P<'db, SourceFile<'db>>, AtomicBool>,
}

impl<'db> Published<'db> {
    pub(crate) fn contains(&self, symbol: P<'db, Symbol<'db>>) -> bool {
        self.symbols.contains(&symbol)
    }

    fn status(
        &self,
        file: P<'db, SourceFile<'db>>,
        options: P<'db, crate::CompilerOptions>,
    ) -> Option<&AtomicBool> {
        let entry = self.clean.get(&file)?;
        (self.options == options || *self.options == *options).then_some(entry)
    }
}

impl<'db: 'cx, 'cx> Checker<'db, 'cx> {
    // Binding and inclusion diagnostics still come from the current program.
    // Only the checker walk of an unchanged, clean bundled file can be reused.
    pub(crate) fn library_diagnostics(
        &mut self,
        ctx: &tsrs_core::context::Context,
        file: P<'db, SourceFile<'db>>,
    ) -> Vec<P<'db, ast::Diagnostic<'db>>> {
        use tsrs_core::context::{CheckerLifetime, get_checker_lifetime};
        let Some(published) = self
            .published_library_symbols
            .as_ref()
            .filter(|_| {
                get_checker_lifetime(ctx) == CheckerLifetime::Diagnostics && !ctx.is_canceled()
            })
            .cloned()
        else {
            return self.get_diagnostics(ctx, file, false);
        };
        let Some(status) = published.status(file, self.compiler_options) else {
            return self.get_diagnostics(ctx, file, false);
        };
        // An edit can reach library declarations before their turn in the
        // checking order. Finish pending work and keep any diagnostics
        // this checker has already produced for the file.
        if status.load(Ordering::Relaxed)
            && self.deferred_diagnostic_callbacks.is_empty()
            && !self.deferred_type_argument_checks.contains_key(&file)
            && self.statements_checked_in_pieces.is_none()
            && self.too_complex_nodes.is_empty()
            && self
                .source_file_links
                .try_get(file)
                .is_none_or(|links| links.deferred_nodes.is_empty())
        {
            self.check_not_canceled();
            return self.diagnostics.get_diagnostics_for_file(file);
        }
        let result = self.get_diagnostics(ctx, file, false);
        if !self.was_canceled
            && !ctx.is_canceled()
            && self.diagnostics.count() == 0
            && self.deferred_diagnostic_callbacks.is_empty()
        {
            // The bit itself is the complete result. A stale false just
            // causes another walk.
            status.store(true, Ordering::Relaxed);
        }
        result
    }
}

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
        let published: PublishedSymbols = Arc::new(Published {
            symbols: checker
                .merged_symbols
                .slots()
                .filter_map(Cell::get)
                .chain([checker.global_this_symbol, checker.undefined_symbol])
                .collect(),
            options: checker.compiler_options,
            clean: self.sources.iter().map(|&file| (file, AtomicBool::new(false))).collect(),
        });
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
