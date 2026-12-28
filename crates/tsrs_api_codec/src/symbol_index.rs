// Go `getSourceFileSymbolIndex` (tsc/internal/api/session.go): the file-owned (non-transient) binder
// symbols reachable from a source file's nodes, locals, global exports and pattern ambient modules,
// plus their parents, export symbols, members and exports. Used to resolve file-owned symbol
// references (`SymbolOwnerKindFile`) by id. Like Go, the index is computed once per source file.

use std::cmp::Ordering;

use rustc_hash::{FxBuildHasher, FxHashMap};
use tsrs_ast::NodeHandle as _;
use tsrs_ast::{Node, SourceFile, Symbol, SymbolFlags};
use tsrs_core::P;

struct Index<'db> {
    file: P<'db, SourceFile<'db>>,
    symbols: FxHashMap<u64, P<'db, Symbol<'db>>>,
    order: Vec<u64>,
}

impl<'db> Index<'db> {
    fn add(&mut self, symbol: Option<P<'db, Symbol<'db>>>) {
        let Some(symbol) = symbol else { return };
        if symbol.flags().intersects(SymbolFlags::Transient) {
            return;
        }
        if tsrs_ast::get_source_file_of_symbol(symbol) != Some(self.file) {
            // Go asserts this; a foreign symbol is never part of this file's index.
            return;
        }
        let id = tsrs_ast::get_symbol_id(symbol).0;
        if self.symbols.insert(id, symbol).is_some() {
            return;
        }
        self.order.push(id);
        self.add(symbol.parent());
        self.add(symbol.export_symbol());
        for table in [symbol.members(), symbol.exports()].into_iter().flatten() {
            for child in table.values() {
                self.add(Some(child));
            }
        }
    }

    fn visit(&mut self, node: P<'db, Node<'db>>) {
        self.add(node.symbol());
        self.add(node.local_symbol());
        if let Some(locals) = node.locals() {
            for symbol in locals.values() {
                self.add(Some(symbol));
            }
        }
        node.for_each_child(&mut |child: P<'db, Node<'db>>| {
            self.visit(child);
            false
        });
        let file = self.file;
        for jsdoc in node.jsdoc(Some(file.get())) {
            self.visit(*jsdoc);
        }
    }
}

/// The file-owned symbol with `id` in `file`, if any.
pub fn source_file_symbol<'db>(
    file: P<'db, SourceFile<'db>>,
    id: u64,
) -> Option<P<'db, Symbol<'db>>> {
    file.get_or_compute_api_symbol_index(|| compute_index(file)).by_id.get(&id).copied()
}

pub fn file_symbol_id<'db>(file: P<'db, SourceFile<'db>>, symbol: P<'db, Symbol<'db>>) -> u64 {
    let local = tsrs_ast::get_symbol_id(symbol).0;
    let index = file.get_or_compute_api_symbol_index(|| compute_index(file));
    index.aliases.get(&local).copied().unwrap_or(local)
}

fn compute_index<'db>(file: P<'db, SourceFile<'db>>) -> tsrs_ast::ApiSymbolIndex<'db> {
    let capacity = file.symbol_count.get();
    let mut index = Index {
        file,
        order: Vec::with_capacity(capacity),
        symbols: FxHashMap::with_capacity_and_hasher(capacity, FxBuildHasher),
    };
    index.visit(file.as_node());
    if let Some(globals) = file.global_exports() {
        for symbol in globals.values() {
            index.add(Some(symbol));
        }
    }
    for module in file.pattern_ambient_modules() {
        index.add(Some(module.symbol));
    }
    // Binder symbols are visited in syntax and table insertion order. Only
    // IDs cross graphs. Transient and foreign symbols never enter this list.
    let version = file.api_version();
    let mut order = index.order;
    let ids = version.symbol_ids.get_or_init(|| std::mem::take(&mut order).into_boxed_slice());
    if order.is_empty() {
        return tsrs_ast::ApiSymbolIndex { by_id: index.symbols, aliases: FxHashMap::default() };
    }
    assert_eq!(ids.len(), order.len(), "inconsistent binder symbols for a single file version");
    let mut aliases = FxHashMap::with_capacity_and_hasher(ids.len(), FxBuildHasher);
    let mut by_id = FxHashMap::with_capacity_and_hasher(ids.len(), FxBuildHasher);
    for (local, &wire) in order.into_iter().zip(ids.iter()) {
        by_id.insert(wire, index.symbols[&local]);
        aliases.insert(local, wire);
    }
    tsrs_ast::ApiSymbolIndex { by_id, aliases }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "passed to sort_by, which hands the comparator references"
)]
pub fn compare_file_symbols<'db>(
    left: &P<'db, Symbol<'db>>,
    right: &P<'db, Symbol<'db>>,
) -> Ordering {
    let (ld, rd) = (left.declarations(), right.declarations());
    if ld.is_empty() != rd.is_empty() {
        return if ld.is_empty() { Ordering::Greater } else { Ordering::Less };
    }
    if !ld.is_empty() {
        let order = ld[0].pos().cmp(&rd[0].pos());
        if order != Ordering::Equal {
            return order;
        }
    }
    // Go compares the (escaped-name) strings bytewise.
    left.name()
        .cmp(right.name())
        .then_with(|| tsrs_ast::get_symbol_id(*left).0.cmp(&tsrs_ast::get_symbol_id(*right).0))
}
