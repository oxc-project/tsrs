//! Operations on a live cached file. A client can keep encoded bytes and
//! protocol handles. All graph access borrows the file.

use std::num::NonZeroU32;

use tsrs_ast::{
    ApiNodeIndex, CheckFlags, Kind, Node, SourceFile, SourceFileParseOptions, Symbol, SymbolFlags,
};
use tsrs_core::{P, ScriptKind, binary_search_unique_func};

use crate::encoder::{self, EncodeError, NodeIndexError, SourceVisitor};

struct FileNodes<'db>(Vec<Option<P<'db, Node<'db>>>>);

impl<'db> SourceVisitor<'db> for FileNodes<'db> {
    fn record(&mut self, node: Option<P<'db, Node<'db>>>) {
        self.0.push(node);
    }
}

/// A view of one file, borrowed from a lease or a live program.
#[derive(Clone, Copy)]
pub struct LeasedSource<'db, 'file> {
    file: &'file SourceFile<'db>,
}

impl<'db, 'file> LeasedSource<'db, 'file> {
    pub fn new(file: &'file SourceFile<'db>) -> Self {
        Self { file }
    }

    pub fn same_file(self, other: LeasedSource<'db, '_>) -> bool {
        std::ptr::eq(self.file, other.file)
    }

    pub fn text(self) -> &'file str {
        self.file.text()
    }

    pub fn parse_options(self) -> &'file SourceFileParseOptions {
        self.file.parse_options()
    }

    pub fn script_kind(self) -> ScriptKind {
        self.file.script_kind()
    }

    pub fn hash(self) -> String {
        encoder::source_file_hash(self.file)
    }

    pub fn node_id(self) -> u64 {
        self.file.api_node_id().0
    }

    pub fn diagnostic_codes(self) -> impl ExactSizeIterator<Item = i32> + 'file {
        self.file.diagnostics().iter().map(|d| d.code())
    }

    fn records(self) -> FileNodes<'db> {
        FileNodes(Vec::with_capacity(self.file.node_count.get() + 2))
    }

    fn index(self) -> &'file ApiNodeIndex<'db> {
        self.file
            .get_or_compute_api_node_index(|| encoder::visit_source(self.file, self.records()).0)
    }

    /// Assign the file ID only after the encoder has visited the tree.
    pub fn encode(self) -> Result<Vec<u8>, EncodeError> {
        let (mut data, records) = encoder::encode_source_with(self.file, self.records())?;
        self.file.get_or_compute_api_node_index(|| records.0);
        encoder::set_source_file_id(&mut data, self.node_id());
        Ok(data)
    }

    /// Resolve an exact wire index without exporting the graph handle.
    pub fn node(self, index: u32) -> Result<OriginalNode<'db, 'file>, NodeIndexError> {
        let index = NonZeroU32::new(index).ok_or(NodeIndexError::OutOfRange)?;
        let node = self
            .index()
            .nodes
            .get(index.get() as usize)
            .ok_or(NodeIndexError::OutOfRange)?
            .ok_or(NodeIndexError::NotNode)?;
        Ok(OriginalNode { file: self, node })
    }

    pub fn symbol(self, id: u64) -> Option<LeasedSymbol<'db, 'file>> {
        let symbol = crate::source_file_symbol(self.file.as_p(), id)?;
        Some(LeasedSymbol { file: self, symbol })
    }

    fn handle(self, node: P<'db, Node<'db>>) -> String {
        let index = self.index();
        let nodes = &index.nodes;
        let sorted = index.sorted.get_or_init(|| encoder::sorted_node_indices(nodes));
        let target = tsrs_ast::get_node_id(node);
        let (i, found) = binary_search_unique_func(sorted, |_, &index| {
            tsrs_ast::get_node_id(nodes[index.get() as usize].unwrap()).cmp(&target)
        });
        let pos = if found { sorted[i].get() } else { 0 };
        format!("{}.{}.#{}.{}", pos, node.kind() as u32, self.node_id(), &*self.file.path().0)
    }
}

/// A checked printer original or declaration belonging to a live file.
#[derive(Clone, Copy)]
pub struct OriginalNode<'db, 'file> {
    file: LeasedSource<'db, 'file>,
    node: P<'db, Node<'db>>,
}

impl<'db, 'file> OriginalNode<'db, 'file> {
    pub(crate) fn raw(self) -> P<'db, Node<'db>> {
        self.node
    }

    pub fn kind(self) -> Kind {
        self.node.kind()
    }

    pub fn symbol(self) -> Option<LeasedSymbol<'db, 'file>> {
        Some(LeasedSymbol { file: self.file, symbol: self.node.symbol()? })
    }
}

/// File-owned binder symbol. Declaration references leave the lease as
/// protocol strings, and related symbols carry the same lifetime.
#[derive(Clone, Copy)]
pub struct LeasedSymbol<'db, 'file> {
    file: LeasedSource<'db, 'file>,
    symbol: P<'db, Symbol<'db>>,
}

impl<'db, 'file> LeasedSymbol<'db, 'file> {
    pub fn owner(self) -> Option<LeasedSource<'db, 'file>> {
        if self.flags().intersects(SymbolFlags::Transient) || self.file.file.is_content_mapped() {
            return None;
        }
        (tsrs_ast::get_source_file_of_symbol(self.symbol)? == self.file.file.as_p())
            .then_some(self.file)
    }

    pub fn id(self) -> u64 {
        crate::file_symbol_id(self.file.file.as_p(), self.symbol)
    }

    pub fn name(self) -> &'file str {
        self.symbol.name()
    }

    pub fn flags(self) -> SymbolFlags {
        self.symbol.flags()
    }

    pub fn check_flags(self) -> CheckFlags {
        self.symbol.check_flags()
    }

    pub fn parent(self) -> Option<Self> {
        Some(Self { symbol: self.symbol.parent()?, ..self })
    }

    pub fn export_symbol(self) -> Option<Self> {
        Some(Self { symbol: self.symbol.export_symbol()?, ..self })
    }

    pub fn members(self) -> Vec<Self> {
        self.symbol.members().map_or_else(Vec::new, |table| self.ordered(table.values()))
    }

    pub fn exports(self) -> Vec<Self> {
        self.symbol.exports().map_or_else(Vec::new, |table| self.ordered(table.values()))
    }

    fn ordered(self, mut symbols: Vec<P<'db, Symbol<'db>>>) -> Vec<Self> {
        symbols.sort_by(crate::compare_file_symbols);
        symbols.into_iter().map(|symbol| Self { symbol, ..self }).collect()
    }

    pub fn declarations(self) -> impl Iterator<Item = String> + 'file {
        self.symbol.declarations().iter().map(move |&node| self.file.handle(node))
    }

    pub fn value_declaration(self) -> Option<String> {
        self.symbol.value_declaration().map(|node| self.file.handle(node))
    }
}
