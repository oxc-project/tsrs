//! Port of the pinned `tsc/internal/api/encoder/encoder.go` (hand-written part). The per-kind tables live in
//! `generated.rs`.
//!
//! The public index owns a snapshot. A session can also visit each record
//! during the original walk for use with its live checker and printer.

use crate::index::Records;
pub use crate::index::{CachedNodeIndexTable, NodeIndexError, NodeIndexTable, NodeView};
use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

use rustc_hash::FxHashMap;
use tsrs_ast::*;
use tsrs_core::goslices::sort_func;
use tsrs_core::{P, TextPos};
use tsrs_spanmap::{Feature, SpanMap};

use crate::format::*;
use crate::generated::{
    children_property_mask, node_common_data, node_data_type, record_extended_data,
    record_node_strings,
};
use crate::msgpack;
use crate::positionmap::PositionMap;
use crate::stringtable::StringTable;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// A node kind the pinned encoder refuses to encode (Go panics; e.g. `SyntheticExpression`).
    Unencodable(Kind),
    /// A section grew past what a uint32 / 24-bit field can address.
    TooLarge(&'static str),
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EncodeError::Unencodable(k) => write!(f, "{k:?} cannot be encoded"),
            EncodeError::TooLarge(what) => {
                write!(f, "encoded {what} exceeds the binary format limits")
            }
        }
    }
}

impl std::error::Error for EncodeError {}

/// A visitor for a caller that already has the original AST.
///
/// Called synchronously
/// during encoding, once for each record including the nil sentinel and lists.
/// Any retained AST handles still require their original owners.
pub trait SourceVisitor<'db>: 'db {
    fn record(&mut self, node: Option<P<'db, Node<'db>>>);

    /// The next record begins an attached `JSDoc` tree, outside the ordinary children.
    fn attachment(&mut self) {}

    /// The subtree of this wire index is complete.
    fn finish(&mut self, _index: u32) {}
}

/// Go `GetIndex` sorts non-nil records by node ID. IDs are assigned lazily
/// in comparison order.
///
/// A shared `JSDoc` node can occur at several indices.
/// Both this sort and the binary search decide which occurrence Go returns.
pub fn sorted_node_indices<'db>(nodes: &[Option<P<'db, Node<'db>>>]) -> Vec<NonZeroU32> {
    let mut indices: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, node)| {
            node.as_ref()?;
            NonZeroU32::new(u32::try_from(i).expect("encoder index exceeds uint32"))
        })
        .collect();
    sort_func(&mut indices, |&a, &b| {
        let ia = get_node_id(nodes[a.get() as usize].unwrap());
        let ib = get_node_id(nodes[b.get() as usize].unwrap());
        ia.cmp(&ib)
    });
    indices
}

/// Mutable state threaded through the generated `record_extended_data` dispatch.
pub(crate) struct EncodeContext<'db> {
    strs: StringTable<'db>,
    position_map: PositionMap,
    pub(crate) extended_data: Vec<u8>,
    structured_data: Vec<u8>,
}

impl EncodeContext<'_> {
    fn utf16(&self, pos: TextPos) -> u32 {
        match pos {
            TextPos::Synthetic => u32::MAX,
            TextPos::Source(pos) => self.position_map.utf8_to_utf16(i64::from(pos.get())) as u32,
        }
    }
}

fn append_u32s(buf: &mut Vec<u8>, values: &[u32]) {
    buf.extend(values.iter().flat_map(|v| v.to_le_bytes()));
}

/// Go `hasModifiers`.
pub(crate) fn has_modifiers<'db>(modifiers: Option<P<'db, ModifierList<'db>>>) -> bool {
    modifiers.is_some_and(|m| !m.list.nodes().is_empty())
}

/// Presence of an optional child, used by the generated children masks (`!= nil` in Go).
pub(crate) trait Present {
    fn present(&self) -> bool;
}
impl<'db> Present for P<'db, Node<'db>> {
    fn present(&self) -> bool {
        true
    }
}
impl<'db> Present for P<'db, NodeList<'db>> {
    fn present(&self) -> bool {
        true
    }
}
impl<T> Present for Option<T> {
    fn present(&self) -> bool {
        self.is_some()
    }
}
pub(crate) fn present<T: Present + Copy>(v: T) -> bool {
    v.present()
}

/// Go `SourceFileHash`: the 128-bit content hash as 32 hex digits (hi then lo).
pub fn source_file_hash(file: &SourceFile<'_>) -> String {
    let h = file.hash.get();
    format!("{:016x}{:016x}", (h >> 64) as u64, h as u64)
}

/// `source_file_hash` written into `out` without allocating.
pub fn source_file_hash_into<'a>(file: &SourceFile<'_>, out: &'a mut [u8; 32]) -> &'a str {
    let h = file.hash.get();
    for (i, digit) in out.iter_mut().enumerate() {
        *digit = b"0123456789abcdef"[((h >> (124 - 4 * i)) & 0xf) as usize];
    }
    std::str::from_utf8(out).unwrap_or_default()
}

/// Go `SetSourceFileLease`.
pub fn set_source_file_lease(data: &mut [u8], lease: u64) {
    data[HEADER_OFFSET_SOURCE_FILE_LEASE..HEADER_OFFSET_SOURCE_FILE_LEASE + 8]
        .copy_from_slice(&lease.to_le_bytes());
}

/// Go `SetSourceFileID`.
pub fn set_source_file_id(data: &mut [u8], id: u64) {
    data[HEADER_OFFSET_SOURCE_FILE_ID..HEADER_OFFSET_SOURCE_FILE_ID + 8]
        .copy_from_slice(&id.to_le_bytes());
}

fn encode_parse_options(opts: ExternalModuleIndicatorOptions) -> u32 {
    (opts.jsx as u32) | ((opts.force as u32) << 1)
}

/// Go `EncodeSourceFile`.
///
/// The returned index owns the node properties and child links it exposes.
pub fn encode_source_file(file: &SourceFile<'_>) -> Result<(Vec<u8>, NodeIndexTable), EncodeError> {
    encode_node(file.db, file.as_node(), Some(file))
}

/// Go `EncodeNode`. The optional file supplies `JSDoc` and the position map.
///
/// Synthesized nodes can refer to more than one arena. Only the walk needs
/// those arenas, even when the caller keeps the resulting table.
pub fn encode_node<'db>(
    db: tsrs_ast::Db<'db>,
    node: P<'db, Node<'db>>,
    source_file: Option<&SourceFile<'db>>,
) -> Result<(Vec<u8>, NodeIndexTable), EncodeError> {
    let records = Records::new(source_file.map_or(0, |f| f.node_count.get()) + 2);
    let (bytes, records) = encode_tree(db, node, source_file, records)?;
    Ok((bytes, NodeIndexTable::new(records, source_file)))
}

/// Encode a one-shot source file with its `JSDoc` and position map, without retaining an index.
pub fn encode_source_bytes(file: &SourceFile<'_>) -> Result<Vec<u8>, EncodeError> {
    encode_bytes(file.db, file.as_node(), Some(file))
}

/// Encode a synthesized node without retaining an index.
pub fn encode_node_bytes<'db>(
    db: tsrs_ast::Db<'db>,
    node: P<'db, Node<'db>>,
) -> Result<Vec<u8>, EncodeError> {
    encode_bytes(db, node, None)
}

pub(crate) fn encode_bytes<'db>(
    db: tsrs_ast::Db<'db>,
    node: P<'db, Node<'db>>,
    file: Option<&SourceFile<'db>>,
) -> Result<Vec<u8>, EncodeError> {
    struct Ignore;
    impl<'db> SourceVisitor<'db> for Ignore {
        fn record(&mut self, _: Option<P<'db, Node<'db>>>) {}
    }
    encode_tree(db, node, file, Ignore).map(|(bytes, _)| bytes)
}

/// Encode a source file and visit its records in the same walk.
pub fn encode_source_with<'db, V: SourceVisitor<'db>>(
    file: &SourceFile<'db>,
    visitor: V,
) -> Result<(Vec<u8>, V), EncodeError> {
    encode_tree(file.db, file.as_node(), Some(file), visitor)
}

/// Walks `root` in exactly the order of the pinned encoder: Go `visitChildrenInEncodingOrder` (`VisitEachChild`
/// except for `JSDocParameterTag` and `JSDocPropertyTag`) with the `VisitNodes` and `VisitModifiers` hooks
/// overridden, then the node's `JSDoc`. `enter_node` gets each node, `enter_list` each `NodeList` (modifier lists
/// only when non-empty); each returns the state that `leave` restores after the children.
trait Walker<'db> {
    fn enter_node(&mut self, node: P<'db, Node<'db>>) -> (u32, u32);
    fn enter_list(&mut self, list: &NodeList<'db>) -> (u32, u32);
    fn attachment(&mut self);
    fn leave(&mut self, saved: (u32, u32));
}

/// Go `visitChildrenInEncodingOrder`: visits the children of node in the order of its child property mask bits,
/// which is not always the order `VisitEachChild` uses.
fn visit_children_in_encoding_order<'db>(v: &mut NodeVisitor<'db>, node: P<'db, Node<'db>>) {
    match node.kind() {
        Kind::JSDocParameterTag | Kind::JSDocPropertyTag => {
            let tag = node.as_jsdoc_parameter_or_property_tag();
            v.visit_node(Some(tag.tag_name()));
            v.visit_node(Some(tag.name()));
            v.visit_node(tag.type_expression);
            let visit_nodes = v.hooks.visit_nodes.clone().unwrap();
            visit_nodes(tag.comment(), v);
        }
        _ => {
            v.visit_each_child(Some(node));
        }
    }
}

fn walk_children<'db, W: Walker<'db> + 'db>(
    db: tsrs_ast::Db<'db>,
    root: P<'db, Node<'db>>,
    file: Option<&SourceFile<'db>>,
    state: &Rc<RefCell<W>>,
) {
    // Visitor hooks own their captures. Copy the existing arena handle for the
    // synchronous walk so the caller need only lend its file for this call.
    let file = file.map(SourceFile::as_p);
    let visit: VisitFn<'db> = {
        let state = Rc::clone(state);
        Rc::new(
            move |v: &mut NodeVisitor<'db>, node: P<'db, Node<'db>>| -> Option<P<'db, Node<'db>>> {
                let saved = state.borrow_mut().enter_node(node);
                visit_children_in_encoding_order(v, node);
                if let Some(file) = file {
                    let visit = v.visit.clone().unwrap();
                    for &jsdoc in node.jsdoc(Some(file.get())) {
                        state.borrow_mut().attachment();
                        visit(v, jsdoc);
                    }
                }
                state.borrow_mut().leave(saved);
                Some(node)
            },
        )
    };
    let visit_list = {
        let state = Rc::clone(state);
        move |list: &NodeList<'db>, v: &mut NodeVisitor<'db>| {
            let saved = state.borrow_mut().enter_list(list);
            v.visit_slice(list.nodes());
            state.borrow_mut().leave(saved);
        }
    };
    let visit_list = Rc::new(visit_list);
    let hooks = NodeVisitorHooks {
        visit_nodes: Some({
            let visit_list = Rc::clone(&visit_list);
            Rc::new(move |list: Option<P<'db, NodeList<'db>>>, v: &mut NodeVisitor<'db>| {
                if let Some(list) = list {
                    visit_list(&list, v);
                }
                list
            })
        }),
        visit_modifiers: Some({
            let visit_list = Rc::clone(&visit_list);
            Rc::new(move |mods: Option<P<'db, ModifierList<'db>>>, v: &mut NodeVisitor<'db>| {
                if let Some(m) = mods
                    && !m.list.nodes().is_empty()
                {
                    visit_list(&m.list, v);
                }
                mods
            })
        }),
        ..Default::default()
    };
    let mut visitor = new_node_visitor(db, Some(visit), None, hooks);
    visit_children_in_encoding_order(&mut visitor, root);
    if let Some(file) = file {
        let visit = visitor.visit.clone().unwrap();
        for &jsdoc in root.jsdoc(Some(file.get())) {
            state.borrow_mut().attachment();
            visit(&mut visitor, jsdoc);
        }
    }
}

struct EncodeState<'db, R> {
    cx: EncodeContext<'db>,
    nodes: Vec<u8>,
    table: R,
    node_index_map: Option<FxHashMap<P<'db, Node<'db>>, u32>>,
    parent_index: u32,
    node_count: u32,
    prev_index: u32,
    error: Option<EncodeError>,
}

impl<R> EncodeState<'_, R> {
    /// Go: `saveParentIndex := parentIndex; currentIndex := nodeCount; prevIndex = 0; parentIndex = currentIndex`.
    fn descend(&mut self) -> (u32, u32) {
        let saved = (self.parent_index, self.node_count);
        self.prev_index = 0;
        self.parent_index = self.node_count;
        saved
    }

    fn link_prev(&mut self) {
        if self.prev_index != 0 {
            let at = self.prev_index as usize * NODE_SIZE + NODE_OFFSET_NEXT;
            self.nodes[at..at + 4].copy_from_slice(&self.node_count.to_le_bytes());
        }
    }
}

impl<'db, R: SourceVisitor<'db>> Walker<'db> for EncodeState<'db, R> {
    fn enter_list(&mut self, list: &NodeList<'db>) -> (u32, u32) {
        self.node_count += 1;
        self.table.record(None);
        self.link_prev();
        let pos = self.cx.utf16(list.pos());
        let end = if list.nodes().last().is_some_and(|node| node.has_trailing_comma_marker()) {
            u32::MAX - 1
        } else {
            self.cx.utf16(list.end())
        };
        let values = [
            SYNTAX_KIND_NODE_LIST,
            pos,
            end,
            0,
            self.parent_index,
            list.nodes().len() as u32,
            list.has_trailing_comma() as u32,
        ];
        append_u32s(&mut self.nodes, &values);
        self.descend()
    }

    fn enter_node(&mut self, node: P<'db, Node<'db>>) -> (u32, u32) {
        self.node_count += 1;
        self.table.record(Some(node));
        self.link_prev();
        let data = match get_node_data(node, &mut self.cx) {
            Ok(d) => d,
            Err(e) => {
                self.error.get_or_insert(e);
                0
            }
        };
        let values = [
            node.kind() as u32,
            self.cx.utf16(node.pos()),
            self.cx.utf16(node.end()),
            0,
            self.parent_index,
            data,
            node.flags().bits(),
        ];
        append_u32s(&mut self.nodes, &values);
        if let Some(map) = &mut self.node_index_map
            && let Some(slot) = map.get_mut(&node)
        {
            *slot = self.node_count;
        }
        self.descend()
    }

    fn attachment(&mut self) {
        self.table.attachment();
    }

    fn leave(&mut self, (saved_parent, current): (u32, u32)) {
        self.table.finish(current);
        self.prev_index = current;
        self.parent_index = saved_parent;
    }
}

fn get_node_data<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<u32, EncodeError> {
    let t = node_data_type(node);
    Ok(match t {
        NODE_DATA_TYPE_CHILDREN => {
            t | node_common_data(node)? | children_property_mask(node) as u32
        }
        NODE_DATA_TYPE_STRING => {
            let idx = record_node_strings(node, &mut cx.strs);
            if idx > NODE_DATA_STRING_INDEX_MASK {
                return Err(EncodeError::TooLarge("string table"));
            }
            t | node_common_data(node)? | idx
        }
        _ => {
            let off = record_extended_data(node, cx)?;
            if off > NODE_DATA_STRING_INDEX_MASK {
                return Err(EncodeError::TooLarge("extended data"));
            }
            t | node_common_data(node)? | off
        }
    })
}

fn encode_tree<'db, R: SourceVisitor<'db>>(
    db: tsrs_ast::Db<'db>,
    root: P<'db, Node<'db>>,
    source_file: Option<&SourceFile<'db>>,
    table: R,
) -> Result<(Vec<u8>, R), EncodeError> {
    let is_source_file = root.kind() == Kind::SourceFile;
    let file_text = if is_source_file && root.as_source_file().text_has_lone_surrogates.get() {
        tsrs_core::stringutil::js_string_as_wtf8(root.as_source_file().text())
    } else {
        std::borrow::Cow::Borrowed(if is_source_file {
            root.as_source_file().text().as_bytes()
        } else {
            &[]
        })
    };
    let position_map = PositionMap::for_source(
        source_file.map_or("", |f| f.text()),
        source_file.is_some_and(|f| f.text_has_lone_surrogates.get()),
    );
    let initial = source_file.map_or(0, |f| f.node_count.get());
    let mut node_index_map = None;
    if is_source_file {
        let sf = root.as_source_file();
        let emi = sf.external_module_indicator.get();
        let common_js = sf.common_js_module_indicator();
        let mut total = sf.imports().len() + sf.module_augmentations.get().len();
        total += usize::from(common_js.is_some());
        if emi.is_some_and(|e| e != root) {
            total += 1;
        }
        if total > 0 {
            let mut map = FxHashMap::with_capacity_and_hasher(total, rustc_hash::FxBuildHasher);
            map.extend(sf.imports().iter().chain(sf.module_augmentations.get()).map(|&n| (n, 0)));
            if let Some(e) = emi.filter(|&e| e != root) {
                map.insert(e, 0);
            }
            if let Some(indicator) = common_js {
                map.insert(indicator, 0);
            }
            node_index_map = Some(map);
        }
    }
    let mut state = EncodeState {
        cx: EncodeContext {
            strs: StringTable::new(
                file_text,
                if is_source_file { source_file.map_or(0, |f| f.text_count.get()) } else { 0 },
            ),
            position_map,
            extended_data: Vec::new(),
            structured_data: Vec::new(),
        },
        nodes: Vec::with_capacity((initial + 2) * NODE_SIZE),
        table,
        node_index_map,
        parent_index: 0,
        node_count: 0,
        prev_index: 0,
        error: None,
    };
    state.table.record(None); // index 0 = nil sentinel
    append_u32s(&mut state.nodes, &[0, 0, 0, 0, 0, 0, 0]);

    state.node_count += 1;
    state.parent_index += 1;
    state.table.record(Some(root)); // index 1 = root node
    let sf_extended_data_offset = state.cx.extended_data.len();
    let data = get_node_data(root, &mut state.cx)?;
    let values = [
        root.kind() as u32,
        state.cx.utf16(root.pos()),
        state.cx.utf16(root.end()),
        0,
        0,
        data,
        root.flags().bits(),
    ];
    append_u32s(&mut state.nodes, &values);

    let state = Rc::new(RefCell::new(state));
    walk_children(db, root, source_file, &state);
    let mut state = Rc::try_unwrap(state).ok().expect("visitor released").into_inner();
    if let Some(e) = state.error.take() {
        return Err(e);
    }

    let mut hash = 0u128;
    let mut parse_opts = 0u32;
    if is_source_file {
        let sf = root.as_source_file();
        hash = source_file.map_or(sf.hash.get(), |f| f.hash.get());
        parse_opts = encode_parse_options(sf.parse_options().external_module_indicator_options);
        let map = state.node_index_map.take().unwrap_or_default();
        let imports_offset =
            encode_node_index_array(sf.imports(), &map, &mut state.cx.structured_data);
        let augmentations_offset = encode_node_index_array(
            sf.module_augmentations.get(),
            &map,
            &mut state.cx.structured_data,
        );
        let ambient_offset =
            encode_string_array(sf.ambient_module_names.get(), &mut state.cx.structured_data);
        let ext = &mut state.cx.extended_data;
        ext[sf_extended_data_offset + 32..sf_extended_data_offset + 36]
            .copy_from_slice(&imports_offset.to_le_bytes());
        ext[sf_extended_data_offset + 36..sf_extended_data_offset + 40]
            .copy_from_slice(&augmentations_offset.to_le_bytes());
        ext[sf_extended_data_offset + 40..sf_extended_data_offset + 44]
            .copy_from_slice(&ambient_offset.to_le_bytes());
        let emi_index = match sf.external_module_indicator.get() {
            None => 0,
            Some(e) if e == root => 1,
            Some(e) => map.get(&e).copied().unwrap_or(0),
        };
        ext[sf_extended_data_offset + 44..sf_extended_data_offset + 48]
            .copy_from_slice(&emi_index.to_le_bytes());
        let common_js_index =
            sf.common_js_module_indicator().and_then(|node| map.get(&node)).copied().unwrap_or(0);
        ext[sf_extended_data_offset + 48..sf_extended_data_offset + 52]
            .copy_from_slice(&common_js_index.to_le_bytes());
    }

    let metadata = (PROTOCOL_VERSION as u32) << 24;
    let offset_string_offsets = HEADER_SIZE;
    let offset_string_data = HEADER_SIZE + state.cx.strs.offsets_len() * 4;
    let offset_extended_data = offset_string_data + state.cx.strs.string_length();
    let offset_structured_data = offset_extended_data + state.cx.extended_data.len();
    let offset_nodes = offset_structured_data + state.cx.structured_data.len();
    let total = offset_nodes + state.nodes.len();
    if total > u32::MAX as usize {
        return Err(EncodeError::TooLarge("source file"));
    }
    let (lo, hi) = (hash as u64, (hash >> 64) as u64);
    let header = [
        metadata,
        lo as u32,
        (lo >> 32) as u32,
        hi as u32,
        (hi >> 32) as u32,
        parse_opts,
        offset_string_offsets as u32,
        offset_string_data as u32,
        offset_extended_data as u32,
        offset_structured_data as u32,
        offset_nodes as u32,
        0,
        0, // source file ID
        0,
        0, // source file lease ID
        0, // binder data offset
    ];
    let mut out = Vec::with_capacity(total);
    append_u32s(&mut out, &header);
    state.cx.strs.encode_into(&mut out);
    out.extend_from_slice(&state.cx.extended_data);
    out.extend_from_slice(&state.cx.structured_data);
    out.extend_from_slice(&state.nodes);
    state.table.finish(1);
    Ok((out, state.table))
}

/// Go `BuildNodeIndexTable`: the index table of `encode_source_file` without encoding. Indices are guaranteed to
/// match because both use the same walk.
pub fn build_node_index_table(file: &SourceFile<'_>) -> NodeIndexTable {
    let records = Records::new(file.node_count.get() + 2);
    NodeIndexTable::new(visit_source(file, records), Some(file))
}

/// Visit exactly the same records as `encode_source_with`, without encoding.
pub fn visit_source<'db, V: SourceVisitor<'db>>(file: &SourceFile<'db>, mut visitor: V) -> V {
    struct Indexer<V>(V, u32);
    impl<'db, V: SourceVisitor<'db>> Walker<'db> for Indexer<V> {
        fn enter_node(&mut self, node: P<'db, Node<'db>>) -> (u32, u32) {
            self.0.record(Some(node));
            self.1 += 1;
            (0, self.1)
        }
        fn enter_list(&mut self, _: &NodeList<'db>) -> (u32, u32) {
            self.0.record(None);
            self.1 += 1;
            (0, self.1)
        }
        fn attachment(&mut self) {
            self.0.attachment();
        }
        fn leave(&mut self, (_, index): (u32, u32)) {
            self.0.finish(index);
        }
    }
    let root = file.as_node();
    visitor.record(None);
    visitor.record(Some(root));
    let state = Rc::new(RefCell::new(Indexer(visitor, 1)));
    walk_children(file.db, root, Some(file), &state);
    let mut visitor = Rc::try_unwrap(state).ok().expect("visitor released").into_inner().0;
    visitor.finish(1);
    visitor
}

// ── hand-written extended data (Go recordExtendedData_*) ──────────────────────

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_source_file<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let sf = node.as_source_file();
    let text_index = cx.strs.add(sf.text(), Kind::SourceFile, node.pos(), node.end());
    let mut original_text_index = text_index;
    if sf.original_text() != sf.text() {
        original_text_index = cx.strs.add(sf.original_text(), Kind::Unknown, 0u32, 0u32);
    }
    let file_name_index = cx.strs.add(sf.file_name(), Kind::Unknown, 0u32, 0u32);
    let path_index = cx.strs.add(&sf.path().0, Kind::Unknown, 0u32, 0u32);
    let pm = &cx.position_map;
    let referenced = encode_file_references(sf.referenced_files(), pm, &mut cx.structured_data);
    let type_refs =
        encode_file_references(sf.type_reference_directives(), pm, &mut cx.structured_data);
    let lib_refs =
        encode_file_references(sf.lib_reference_directives(), pm, &mut cx.structured_data);
    let mut span_map_offset = NO_STRUCTURED_DATA;
    if let Some(span_map) = sf.span_map() {
        span_map_offset = encode_span_map(
            span_map,
            pm,
            &PositionMap::compute(sf.original_text()),
            &mut cx.structured_data,
        );
    }
    let supplemental_file_names: Vec<&str> =
        sf.supplemental_source_files().iter().map(|file| file.get().file_name()).collect();
    let supplemental_offset =
        encode_string_array(&supplemental_file_names, &mut cx.structured_data);
    let mut canonical_index = NO_STRUCTURED_DATA;
    if let Some(canonical) = sf.canonical_source_file() {
        canonical_index = cx.strs.add(canonical.get().file_name(), Kind::Unknown, 0u32, 0u32);
    }
    let mut content_mapper_index = NO_STRUCTURED_DATA;
    if !sf.content_mapper().is_empty() {
        content_mapper_index = cx.strs.add(sf.content_mapper(), Kind::Unknown, 0u32, 0u32);
    }
    let mut virtual_file_name_index = NO_STRUCTURED_DATA;
    if !sf.virtual_file_name().is_empty() {
        virtual_file_name_index = cx.strs.add(sf.virtual_file_name(), Kind::Unknown, 0u32, 0u32);
    }
    let diagnostic_directives_offset = encode_diagnostic_directives(
        sf.diagnostic_directives(),
        pm,
        &PositionMap::compute(sf.original_text()),
        &mut cx.structured_data,
    );
    append_u32s(
        &mut cx.extended_data,
        &[
            text_index,
            file_name_index,
            path_index,
            sf.language_variant() as u32,
            sf.script_kind() as u32,
            referenced,
            type_refs,
            lib_refs,
            NO_STRUCTURED_DATA, // imports (patched after the walk)
            NO_STRUCTURED_DATA, // moduleAugmentations (patched)
            NO_STRUCTURED_DATA, // ambientModuleNames (patched)
            0,                  // externalModuleIndicator (patched)
            0,
            original_text_index,
            span_map_offset,
            supplemental_offset,
            canonical_index,
            content_mapper_index,
            virtual_file_name_index,
            diagnostic_directives_offset,
        ],
    );
    Ok(())
}

fn record_template_like<'db>(
    node: P<'db, Node<'db>>,
    text: &str,
    raw_text: &str,
    flags: TokenFlags,
    cx: &mut EncodeContext<'_>,
) {
    let text_index = cx.strs.add_js_string(text, node.kind(), node.pos(), node.end());
    let raw_index = cx.strs.add(raw_text, node.kind(), node.pos(), node.end());
    append_u32s(&mut cx.extended_data, &[text_index, raw_index, flags.bits()]);
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_template_head<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_template_head();
    record_template_like(node, n.text(), n.raw_text(), n.template_flags(), cx);
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_template_middle<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_template_middle();
    record_template_like(node, n.text(), n.raw_text(), n.template_flags(), cx);
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_template_tail<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_template_tail();
    record_template_like(node, n.text(), n.raw_text(), n.template_flags(), cx);
    Ok(())
}

fn record_literal<'db>(
    node: P<'db, Node<'db>>,
    text: &str,
    flags: TokenFlags,
    cx: &mut EncodeContext<'_>,
) {
    let text_index =
        if matches!(node.kind(), Kind::StringLiteral | Kind::NoSubstitutionTemplateLiteral) {
            cx.strs.add_js_string(text, node.kind(), node.pos(), node.end())
        } else {
            cx.strs.add(text, node.kind(), node.pos(), node.end())
        };
    append_u32s(&mut cx.extended_data, &[text_index, flags.bits()]);
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_string_literal<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_string_literal();
    record_literal(node, n.text(), n.token_flags(), cx);
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_numeric_literal<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_numeric_literal();
    record_literal(node, n.text(), n.token_flags(), cx);
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_big_int_literal<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_big_int_literal();
    record_literal(node, n.text(), n.token_flags(), cx);
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_regular_expression_literal<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_regular_expression_literal();
    record_literal(node, n.text(), n.token_flags(), cx);
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Extended-data encoder callbacks share a fallible signature with encoders that can reject node data."
)]
pub(crate) fn record_extended_data_no_substitution_template_literal<'db>(
    node: P<'db, Node<'db>>,
    cx: &mut EncodeContext<'_>,
) -> Result<(), EncodeError> {
    let n = node.as_no_substitution_template_literal();
    record_literal(node, n.text(), n.template_flags(), cx);
    Ok(())
}

/// Go `getNodeCommonData_SyntheticExpression` panics: the node is checker-internal and never encoded.
pub(crate) fn node_common_data_synthetic_expression<'db>(
    node: P<'db, Node<'db>>,
) -> Result<u32, EncodeError> {
    Err(EncodeError::Unencodable(node.kind()))
}

// ── structured data (msgpack) ─────────────────────────────────────────────────

fn encode_file_references(
    refs: &[P<'_, FileReference>],
    pm: &PositionMap,
    buf: &mut Vec<u8>,
) -> u32 {
    if refs.is_empty() {
        return NO_STRUCTURED_DATA;
    }
    let offset = buf.len() as u32;
    msgpack::write_array_header(buf, refs.len());
    for r in refs {
        msgpack::write_array_header(buf, 5);
        msgpack::write_uint(
            buf,
            pm.utf8_to_utf16(i64::from(
                r.text_range.pos().expect_source("file references have source positions"),
            )) as u32,
        );
        msgpack::write_uint(
            buf,
            pm.utf8_to_utf16(i64::from(
                r.text_range.end().expect_source("file references have source positions"),
            )) as u32,
        );
        msgpack::write_string(buf, &r.file_name);
        msgpack::write_uint(buf, r.resolution_mode.value() as u32);
        msgpack::write_bool(buf, r.preserve);
    }
    offset
}

fn encode_node_index_array<'db>(
    nodes: &[P<'db, Node<'db>>],
    map: &FxHashMap<P<'db, Node<'db>>, u32>,
    buf: &mut Vec<u8>,
) -> u32 {
    if nodes.is_empty() {
        return NO_STRUCTURED_DATA;
    }
    let offset = buf.len() as u32;
    msgpack::write_array_header(buf, nodes.len());
    for n in nodes {
        msgpack::write_uint(buf, map.get(n).copied().unwrap_or(0));
    }
    offset
}

fn encode_string_array(strs: &[&str], buf: &mut Vec<u8>) -> u32 {
    if strs.is_empty() {
        return NO_STRUCTURED_DATA;
    }
    let offset = buf.len() as u32;
    msgpack::write_array_header(buf, strs.len());
    for s in strs {
        msgpack::write_string(buf, s);
    }
    offset
}

// encoder.go:817
fn encode_span_map(
    m: &SpanMap,
    virtual_positions: &PositionMap,
    original_positions: &PositionMap,
    buf: &mut Vec<u8>,
) -> u32 {
    let segments = m.segments();
    let offset = buf.len() as u32;
    msgpack::write_array_header(buf, segments.len());
    for segment in segments {
        let mut tuple_length = 5;
        if segment.features != Feature::All {
            tuple_length = 6;
        }
        msgpack::write_array_header(buf, tuple_length);
        let virtual_start = virtual_positions.utf8_to_utf16(i64::from(segment.virtual_start));
        let virtual_end = virtual_positions.utf8_to_utf16(i64::from(segment.virtual_end));
        let original_start = original_positions.utf8_to_utf16(i64::from(segment.original_start));
        let original_end = original_positions.utf8_to_utf16(i64::from(segment.original_end));
        msgpack::write_uint(buf, virtual_start as u32);
        msgpack::write_uint(buf, (virtual_end - virtual_start) as u32);
        msgpack::write_uint(buf, original_start as u32);
        msgpack::write_uint(buf, (original_end - original_start) as u32);
        msgpack::write_uint(buf, segment.kind.0 as u32);
        if tuple_length == 6 {
            msgpack::write_uint(buf, segment.features.bits());
        }
    }
    offset
}

// encoder.go:846
fn encode_diagnostic_directives(
    directives: &[MappedDiagnosticDirective],
    virtual_positions: &PositionMap,
    original_positions: &PositionMap,
    buf: &mut Vec<u8>,
) -> u32 {
    if directives.is_empty() {
        return NO_STRUCTURED_DATA;
    }
    let offset = buf.len() as u32;
    msgpack::write_array_header(buf, directives.len());
    for directive in directives {
        msgpack::write_array_header(buf, 6);
        let source = |pos: TextPos| {
            i64::from(pos.expect_source("diagnostic directives have source positions"))
        };
        let original_start =
            original_positions.utf8_to_utf16(source(directive.original_range.pos()));
        let original_end = original_positions.utf8_to_utf16(source(directive.original_range.end()));
        let virtual_start = virtual_positions.utf8_to_utf16(source(directive.virtual_range.pos()));
        let virtual_end = virtual_positions.utf8_to_utf16(source(directive.virtual_range.end()));
        msgpack::write_uint(buf, original_start as u32);
        msgpack::write_uint(buf, (original_end - original_start) as u32);
        msgpack::write_uint(buf, virtual_start as u32);
        msgpack::write_uint(buf, (virtual_end - virtual_start) as u32);
        msgpack::write_uint(buf, directive.policy as u32);
        msgpack::write_uint(buf, directive.unused_code as u32);
    }
    offset
}
