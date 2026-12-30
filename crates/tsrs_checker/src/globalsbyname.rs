//! Not in Go: `Program::deferred_globals`. `initialize_checker` merges the globals of every file before the first type
//! is made, so all of them must be parsed. A program that answers a few questions and exits can leave declaration files
//! out of `Program::source_files` instead: the checker asks for the files that declare a global when it first looks the
//! name up, and merges it from them in the program's order, which gives the symbol that merging everything gives.

use crate::*;
use tsrs_ast as ast;

/// The files left out of `Program::source_files`. These can't be left out:
/// - a file that augments a module other than `global`, or declares a pattern ambient module (`declare module '*.css'`)
/// - a module whose `export as namespace` name another file declares, which adds to the module
/// - a script that declares `globalThis`
///
/// Every file is bound, and is the same `P<SourceFile>` that the other methods of the program return for it.
/// `Program::source_files_complete` has to be true, and the checker can't be forked (`Checker::fork`). A caller that asks
/// about a node of a file left out, which it did not get from the checker, calls `Checker::merge_globals_of_file` first.
pub trait DeferredGlobals: Send + Sync {
    /// The files left out that declare global `name`, in any order: in a script, in a `declare global` block (one inside
    /// an ambient module too) or with `export as namespace`. An ambient module's name has its quotes (`"fs"`).
    fn declaring(&self, name: &str) -> Vec<P<SourceFile>>;

    /// All files left out: something lists the globals or searches all modules.
    fn all(&self) -> Vec<P<SourceFile>>;

    /// The position of `file` in the program's order of all files, left out or not. None if it has none.
    fn index_of(&self, file: P<SourceFile>) -> Option<usize>;
}

/// What a checker merged so far.
pub struct GlobalsByName {
    program: &'static dyn DeferredGlobals,
    /// The files of `source_files` that declare each global.
    source_files: FxHashMap<&'static str, Vec<P<SourceFile>>>,
    merged: FxHashSet<Box<str>>,
    /// The tables of the `declare global` blocks seen so far (address). A name found in one is a global too.
    blocks: FxHashSet<usize>,
    /// The ambient modules to merge once the global types exist. None from then on.
    waiting: Option<Vec<Box<str>>>,
    /// All files in the program's order, once something needs them.
    all_files: Option<&'static [P<SourceFile>]>,
    all_merged: bool,
}

impl GlobalsByName {
    pub(crate) fn new(
        program: &'static dyn DeferredGlobals,
        files: &[P<SourceFile>],
    ) -> GlobalsByName {
        let mut source_files: FxHashMap<&str, Vec<_>> = FxHashMap::default();
        for &file in files {
            for name in global_names(file) {
                source_files.entry(name).or_default().push(file);
            }
        }
        GlobalsByName {
            program,
            source_files,
            merged: FxHashSet::default(),
            blocks: FxHashSet::default(),
            waiting: Some(Vec::new()),
            all_files: None,
            all_merged: false,
        }
    }

    fn in_program_order(&self, mut files: Vec<P<SourceFile>>) -> Vec<P<SourceFile>> {
        files.sort_by_cached_key(|&file| (self.program.index_of(file), file.addr()));
        files.dedup();
        files
    }
}

fn script_locals(file: P<SourceFile>) -> Option<P<SymbolTable>> {
    file.locals().filter(|_| !ast::is_external_or_common_js_module(file))
}

/// The `declare global` blocks of `file` with their symbol, which all blocks of one container share.
fn global_blocks(file: P<SourceFile>) -> impl Iterator<Item = (P<Node>, P<Symbol>)> {
    file.module_augmentations().iter().filter_map(|name| {
        let node = name.parent().filter(|&node| ast::is_global_scope_augmentation(node))?;
        Some((node, node.symbol()?))
    })
}

/// The names of the globals that `file` declares, some more than once.
fn global_names(file: P<SourceFile>) -> impl Iterator<Item = &'static str> {
    script_locals(file)
        .into_iter()
        .chain(file.global_exports())
        .chain(global_blocks(file).filter_map(|(_, symbol)| symbol.exports()))
        .flat_map(|table| table.keys())
}

/// Whether global `symbol` is a property of `globalThis`: not block-scoped, and not an ambient module.
pub fn is_property_of_global_this(symbol: P<Symbol>) -> bool {
    !(symbol.flags().intersects(SymbolFlags::BlockScoped)
        || symbol.flags().intersects(SymbolFlags::ValueModule)
            && !symbol.declarations().is_empty()
            && symbol.declarations().iter().all(|d| ast::is_ambient_module(*d)))
}

impl Checker {
    /// Merges the globals that `file` declares.
    pub fn merge_globals_of_file(&mut self, file: P<SourceFile>) {
        if self.globals_by_name.is_some() {
            for name in global_names(file) {
                self.merge_global_named(name);
            }
        }
    }

    /// The part of `initialize_checker` that merges the ambient modules, after the other globals.
    pub(crate) fn merge_waiting_ambient_modules(&mut self) {
        let waiting = self.globals_by_name.as_mut().and_then(|state| state.waiting.take());
        for name in waiting.into_iter().flatten() {
            self.merge_global_named(&name);
        }
        // The members of `globalThis` are the globals and what the program declares for it itself.
        if !self.global_this_symbol.declarations().is_empty() {
            self.merge_all_globals();
        }
    }

    /// Before `name` is looked up in `symbols`: merges it if that is a table of globals.
    #[inline]
    pub(crate) fn merge_global_for_lookup(&mut self, symbols: Option<P<SymbolTable>>, name: &str) {
        if self.globals_by_name.is_some() {
            self.merge_global_for_lookup_worker(symbols, name);
        }
    }

    #[cold]
    #[inline(never)]
    fn merge_global_for_lookup_worker(&mut self, symbols: Option<P<SymbolTable>>, name: &str) {
        if let (Some(symbols), Some(state)) = (symbols, &self.globals_by_name)
            && (symbols == self.globals || state.blocks.contains(&symbols.addr()))
        {
            self.merge_global_named(name);
        }
    }

    /// Does for global `name` what `initialize_checker` does for all, with the files that declare it.
    pub(crate) fn merge_global_named(&mut self, name: &str) {
        let Some(state) = &mut self.globals_by_name else { return };
        if state.merged.contains(name) {
            return;
        }
        if ast::is_ambient_module_symbol_name(name)
            && let Some(waiting) = &mut state.waiting
        {
            waiting.push(name.into());
            return;
        }
        state.merged.insert(name.into());
        let mut files = state.program.declaring(name);
        files.extend(state.source_files.get(name).into_iter().flatten());
        let files = state.in_program_order(files);
        for (node, symbol) in files.iter().flat_map(|&file| global_blocks(file)) {
            state.blocks.extend(node.locals().map(P::addr));
            state.blocks.extend(symbol.exports().map(P::addr));
        }
        let key = ast::HashedName::new(name);
        for &file in &files {
            if let Some(symbol) = script_locals(file).and_then(|table| table.lookup_hashed(key)) {
                self.merge_global_symbol(symbol);
            }
            // UMD exports: the first one wins.
            if let Some((name, symbol)) =
                file.global_exports().and_then(|table| table.lookup_entry(name))
                && !self.globals.has(name)
            {
                self.globals.set(name, symbol);
            }
        }
        for (node, block) in files.iter().flat_map(|&file| global_blocks(file)) {
            if block.declarations()[0] == node
                && let Some(symbol) = block.exports().and_then(|table| table.lookup_hashed(key))
            {
                self.merge_global_symbol(symbol);
                // A block in an ambient module sees what other files declare in that module, and no lookup of the
                // module's name led here.
                let module = ast::find_ancestor(node.parent(), ast::is_ambient_module);
                if let Some(module) = module.and_then(|module| module.symbol()) {
                    self.merge_global_named(module.name());
                }
            }
        }
    }

    /// Before the globals are listed.
    pub(crate) fn merge_all_globals(&mut self) {
        if self.globals_by_name.as_ref().is_some_and(|state| !state.all_merged) {
            for &file in self.all_files() {
                self.merge_globals_of_file(file);
            }
            let state = self.globals_by_name.as_mut().expect("checked above");
            state.all_merged = state.waiting.is_none();
        }
    }

    /// `Program::source_files` and the files left out of it.
    pub(crate) fn all_files(&mut self) -> &'static [P<SourceFile>] {
        let Some(state) = &mut self.globals_by_name else { return self.files };
        if state.all_files.is_none() {
            let mut files = state.program.all();
            files.extend_from_slice(self.files);
            state.all_files = Some(alloc_slice(&state.in_program_order(files)));
        }
        state.all_files.expect("set above")
    }

    /// Whether `symbol` is `globalThis` and its members can't be listed yet, only looked up.
    pub(crate) fn is_unlisted_global_this(&self, symbol: Option<P<Symbol>>) -> bool {
        self.globals_by_name.as_ref().is_some_and(|state| !state.all_merged)
            && symbol == Some(self.global_this_symbol)
    }

    /// Member `name` of `typeof globalThis`, without listing the members.
    pub(crate) fn get_member_of_global_this(&mut self, name: &str) -> Option<P<Symbol>> {
        self.merge_global_named(name);
        self.globals.lookup(name).filter(|&symbol| is_property_of_global_this(symbol))
    }

    /// The position of `file` in the program, for a file that is not in `file_index_map`.
    pub(crate) fn index_of_deferred_file(&mut self, file: P<SourceFile>) -> Option<usize> {
        let index = self.globals_by_name.as_ref()?.program.index_of(file)?;
        self.file_index_map.insert(file, index);
        Some(index)
    }
}
