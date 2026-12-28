//! Node handle strings (session.go `nodeHandleFrom` / `resolveNodeHandle`).
//!
//! Responses use `"<index>.<kind>.#<sourceFileID>.<path>"`; requests use `"<index>.#<sourceFileID>"`. `index` is
//! the `NodeIndexTable` index of the node in its source file, and `sourceFileID` is the source file's node id,
//! which identifies one exact AST.
//!
//! Resolving the source-file id to a file and the index to a node is the session's job (it owns the snapshot
//! that keeps the file alive).

use tsrs_ast::SourceFile;

use crate::encoder::{NodeIndexTable, NodeView};

/// Go `nodeHandleFrom` given the node's file and that file's index table.
pub fn node_handle(table: &NodeIndexTable, file: &SourceFile, node: NodeView<'_>) -> String {
    let file_id = tsrs_ast::get_node_id(file.as_node());
    let index = if table.source_id() == Some(file_id) {
        node.index_in(table)
    } else {
        // A mismatched tree cannot supply a local index for this file.
        0
    };
    format!("{}.{}.#{}.{}", index, node.kind() as u32, file_id.0, &*file.path().0)
}

/// The parts of a request node handle as `resolveNodeHandle` parses them.
#[derive(Debug, PartialEq, Eq)]
pub struct ParsedNodeHandle {
    pub index: u32,
    pub source_file_id: u64,
}

impl ParsedNodeHandle {
    /// The wire index is local to one AST, even when two files have identical text and paths.
    pub fn resolve<'table>(&self, table: &'table NodeIndexTable) -> Option<NodeView<'table>> {
        if table.source_id()?.0 != self.source_file_id {
            return None;
        }
        table.node(self.index)
    }
}

/// Why `resolveNodeHandle` rejected a request node handle.
#[derive(Debug, PartialEq, Eq)]
pub enum NodeHandleError {
    /// Go reports `invalid node handle %q`.
    Invalid,
    /// The index is not a uint32; Go appends the `strconv.ParseUint` error text carried here.
    Index(String),
}

/// The parsing part of Go `resolveNodeHandle` (request format `"index.#sourceFileID"`).
pub fn parse_node_handle(handle: &str) -> Result<ParsedNodeHandle, NodeHandleError> {
    let (index_text, file_key) = handle.split_once('.').ok_or(NodeHandleError::Invalid)?;
    let index = parse_uint(index_text, 32).map_err(NodeHandleError::Index)?;
    let node_id_text = file_key.strip_prefix('#').ok_or(NodeHandleError::Invalid)?;
    let node_id = parse_uint(node_id_text, 64).map_err(|_| NodeHandleError::Invalid)?;
    if node_id == 0 {
        return Err(NodeHandleError::Invalid);
    }
    Ok(ParsedNodeHandle {
        index: u32::try_from(index).expect("ParseUint with bitSize 32 fits u32"),
        source_file_id: node_id,
    })
}

/// Go `%q`, as `*NumError` prints its input.
fn go_quote(s: &str) -> String {
    tsrs_core::gocompat::quote(s.as_bytes(), tsrs_core::gocompat::QuoteStyle::Go)
}

/// Go `strconv.ParseUint(s, 10, bit_size)`; the error is Go's `*NumError` text.
fn parse_uint(s: &str, bit_size: u32) -> Result<u64, String> {
    if s.is_empty() {
        return Err(format!("strconv.ParseUint: parsing {}: invalid syntax", go_quote(s)));
    }
    let max_val = if bit_size == 64 { u64::MAX } else { (1u64 << bit_size) - 1 };
    let cutoff = u64::MAX / 10 + 1;
    let mut n: u64 = 0;
    for c in s.bytes() {
        if !c.is_ascii_digit() {
            return Err(format!("strconv.ParseUint: parsing {}: invalid syntax", go_quote(s)));
        }
        if n >= cutoff {
            return Err(format!("strconv.ParseUint: parsing {}: value out of range", go_quote(s)));
        }
        n *= 10;
        let n1 = n.wrapping_add(u64::from(c - b'0'));
        if n1 < n || n1 > max_val {
            return Err(format!("strconv.ParseUint: parsing {}: value out of range", go_quote(s)));
        }
        n = n1;
    }
    Ok(n)
}

/// Go `resolveNodeHandle` after the file lookup: the node at the handle's index, if any.
pub fn resolve_node_index(table: &NodeIndexTable, index: u32) -> Option<NodeView<'_>> {
    table.node(index)
}
