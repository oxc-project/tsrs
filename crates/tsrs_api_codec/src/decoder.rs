//! Port of the pinned `tsc/internal/api/encoder/decoder.go` (hand-written part); the per-kind factories live in
//! `generated.rs`.
//!
//! Unlike the Go decoder, every read is bounds-checked and malformed input yields a [`DecodeError`] instead of a
//! panic or an endless sibling walk: the bytes come from an API client. Accepted input decodes to the same tree
//! the Go decoder builds.

use tsrs_ast::*;
use tsrs_core::arena::Region;
use tsrs_core::{
    LanguageVariant, P, ScriptKind, TextPos, TextRange, alloc_slice, alloc_str, tspath,
};

use crate::format::*;
use crate::positionmap::PositionMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    TooShort(usize),
    UnsupportedVersion(u8),
    InvalidHeader(String),
    NoNodes,
    InvalidKind(u32),
    UnexpectedKind(Kind),
    InvalidTree(String),
    /// Go `getString`: the index's offset pair lies outside the string offsets section.
    InvalidStringIndex(u32),
    /// Go `getString`: the offset pair is reversed or ends past the string data section.
    InvalidStringOffsets {
        index: u32,
        start: u32,
        end: u32,
        len: usize,
    },
    InvalidString(String),
    InvalidExtendedData(String),
    InvalidCommonData {
        kind: Kind,
        value: u32,
    },
    MissingChild,
    InvalidSourceFilePath(String),
    InvalidSourceFileName(String),
    Unsupported(Kind),
}

// Go reads positions as int32, so a position with the sign bit set is a negative (synthesized) one.
fn decode_text_pos(pos: u32) -> TextPos {
    if i32::try_from(pos).is_err() { TextPos::Synthetic } else { TextPos::source(pos) }
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::TooShort(n) => write!(f, "data too short for header: {n} bytes"),
            DecodeError::UnsupportedVersion(v) => {
                write!(f, "unsupported protocol version {v} (expected {PROTOCOL_VERSION})")
            }
            DecodeError::InvalidHeader(s) => write!(f, "invalid AST header offsets: {s}"),
            DecodeError::NoNodes => write!(f, "no nodes to decode"),
            DecodeError::InvalidKind(k) => write!(f, "invalid node kind {k}"),
            DecodeError::UnexpectedKind(k) => write!(f, "unexpected node kind {k:?}"),
            DecodeError::InvalidTree(s) => write!(f, "invalid node tree: {s}"),
            DecodeError::InvalidStringIndex(idx) => {
                write!(f, "invalid string index {idx}: offset pair exceeds string offsets section")
            }
            DecodeError::InvalidStringOffsets { index, start, end, len } => write!(
                f,
                "invalid string offsets for index {index}: [{start}:{end}] exceeds string data length {len}"
            ),
            DecodeError::InvalidString(s) => write!(f, "invalid string: {s}"),
            DecodeError::InvalidExtendedData(s) => write!(f, "invalid extended data: {s}"),
            DecodeError::InvalidCommonData { kind, value } => {
                write!(f, "invalid common data {value} for {kind:?}")
            }
            DecodeError::MissingChild => write!(f, "missing required child"),
            DecodeError::InvalidSourceFilePath(s) => write!(f, "invalid source file path {s:?}"),
            DecodeError::InvalidSourceFileName(s) => write!(f, "invalid source file name {s:?}"),
            DecodeError::Unsupported(k) => write!(f, "{k:?} cannot be decoded"),
        }
    }
}

impl std::error::Error for DecodeError {}

use tsrs_core::collections::OrderedMap;
use tsrs_printer::emitcontext::{EmitContext, SynthesizedComment, new_emit_context};
use tsrs_printer::emitflags::EmitFlags;
use tsrs_printer::{PrintHandlers, PrinterOptions, new_printer};

/// Print metadata is indexed by nodes in exactly one decoded tree. Keep the
/// context private, and release it before reclaiming the backing storage.
pub struct DecodedPrint<'db> {
    context: std::rc::Rc<EmitContext<'db>>,
    decoded: DecodedNode<'db>,
}

impl<'db> DecodedPrint<'db> {
    pub fn new(db: tsrs_ast::Db<'db>, decoded: DecodedNode<'db>) -> Self {
        Self { context: new_emit_context(db), decoded }
    }

    pub fn tree(&self) -> &DecodedNode<'db> {
        &self.decoded
    }

    pub fn set_emit_node(
        &self,
        index: usize,
        flags: EmitFlags,
        leading: Vec<SynthesizedComment>,
        trailing: Vec<SynthesizedComment>,
    ) -> bool {
        let Some(view) = self.decoded.node(index) else {
            return false;
        };
        let node = view.node;
        self.context.set_emit_flags(node, flags);
        if !leading.is_empty() {
            self.context.set_synthetic_leading_comments(node, leading);
        }
        if !trailing.is_empty() {
            self.context.set_synthetic_trailing_comments(node, trailing);
        }
        true
    }

    pub fn emit_flags(&self, index: usize) -> Option<EmitFlags> {
        self.decoded.node(index).map(|view| self.context.emit_flags(view.node))
    }

    pub fn leading_comments(&self, index: usize) -> Option<Vec<SynthesizedComment>> {
        self.decoded.node(index).map(|view| self.context.get_synthetic_leading_comments(view.node))
    }

    pub fn trailing_comments(&self, index: usize) -> Option<Vec<SynthesizedComment>> {
        self.decoded.node(index).map(|view| self.context.get_synthetic_trailing_comments(view.node))
    }

    /// A source file keeps its own flags even when the client supplies an original.
    pub fn accepts_original(&self, index: usize, kind: Kind) -> bool {
        kind != Kind::SourceFile && self.decoded.node(index).is_some_and(|v| v.kind() == kind)
    }

    /// Print with originals from a live program.
    pub fn print(
        self,
        db: tsrs_ast::Db<'db>,
        options: PrinterOptions,
        originals: &OrderedMap<i64, P<'db, Node<'db>>>,
    ) -> String {
        self.print_with(db, options, originals.iter().map(|(&index, &node)| (index, node)))
    }

    /// Keep the original nodes borrowed for the entire print. Only the printer
    /// context sees the handles, and it is consumed before this call returns.
    pub fn print_originals(
        self,
        db: tsrs_ast::Db<'db>,
        options: PrinterOptions,
        originals: &[(i64, crate::OriginalNode<'db, '_>)],
    ) -> String {
        self.print_with(db, options, originals.iter().map(|&(index, node)| (index, node.raw())))
    }

    fn print_with(
        self,
        db: tsrs_ast::Db<'db>,
        options: PrinterOptions,
        originals: impl Iterator<Item = (i64, P<'db, Node<'db>>)>,
    ) -> String {
        let _scope = self.decoded.region.enter();
        for (index, original) in originals {
            if let Ok(index) = usize::try_from(index)
                && let Some(view) = self.decoded.node(index)
                && self.accepts_original(index, original.kind())
            {
                self.context.set_original(view.node, original);
            }
        }
        let root = self.decoded.root().node;
        let file = is_source_file(root).then(|| root.as_source_file_p());
        new_printer(db, options, PrintHandlers::default(), Some(self.context)).emit(root, file)
    }
}

#[cfg(feature = "insertion")]
impl<'db> DecodedNode<'db> {
    /// Format inside the tree owner and return only the owned edit result.
    pub fn format_for_insertion(
        &self,
        target: P<'db, SourceFile<'db>>,
        pos: u32,
        format_options: tsrs_ls::lsutil::FormatCodeSettings,
    ) -> String {
        // Query the live target before activating the temporary decode region.
        let at_line_start =
            tsrs_ls::format::get_line_start_position_for_position(pos, target) == pos;
        let initial = tsrs_ls::format::get_indentation(pos, target, &format_options, at_line_start);
        let new_line = format_options.new_line_character.clone();
        {
            let _scope = self.region.enter();
            let node = self.root().node;
            let factory =
                tsrs_ast::new_node_factory(target.db, tsrs_ast::NodeFactoryHooks::default());
            let (text, node_with_pos) = tsrs_printer::print_and_position_node(
                &factory,
                node,
                None,
                &new_line,
                usize::try_from(format_options.indent_size).expect("indent size is negative"),
                None,
            );
            let synthetic = tsrs_printer::create_synthetic_source_file(
                &factory,
                &text,
                target.parse_options().clone(),
            );
            let delta = if format_options.indent_size != 0
                && tsrs_ls::format::should_indent_child_node(
                    &format_options,
                    node,
                    None,
                    None,
                    false,
                ) {
                format_options.indent_size
            } else {
                0
            };
            let ctx = tsrs_ls::format::with_format_code_settings(
                &tsrs_ls::format::FormatContext::default(),
                format_options,
                &new_line,
            );
            let changes = tsrs_ls::format::format_node_given_indentation(
                &ctx,
                node_with_pos,
                synthetic,
                target.language_variant(),
                initial,
                delta,
            );
            tsrs_core::apply_bulk_edits(&text, &changes)
        }
    }
}

/// Fully validated decoded records. The wire index is local to this owner.
/// The arena, graph handles and printer context never cross the codec boundary.
pub struct DecodedNode<'db> {
    nodes: Vec<Option<P<'db, Node<'db>>>>,
    indices: std::cell::OnceCell<rustc_hash::FxHashMap<P<'db, Node<'db>>, usize>>,
    region: Region,
}

/// A projection of a decoded record. Child access preserves the tree borrow,
/// including when a child is obtained through a visitor.
#[derive(Clone, Copy)]
pub struct DecodedView<'db, 'tree> {
    tree: &'tree DecodedNode<'db>,
    node: P<'db, Node<'db>>,
}

impl<'db> DecodedNode<'db> {
    fn view(&self, node: P<'db, Node<'db>>) -> DecodedView<'db, '_> {
        DecodedView { tree: self, node }
    }

    pub fn root(&self) -> DecodedView<'db, '_> {
        self.view(self.nodes[1].expect("validated root"))
    }

    /// Missing records and lists have no node.
    pub fn node(&self, index: usize) -> Option<DecodedView<'db, '_>> {
        self.nodes.get(index)?.map(|node| self.view(node))
    }

    pub fn reencode(&self, db: tsrs_ast::Db<'db>) -> Result<Vec<u8>, crate::EncodeError> {
        let _scope = self.region.enter();
        let root = self.root().node;
        let file = is_source_file(root).then(|| root.as_source_file());
        crate::encoder::encode_bytes(db, root, file)
    }

    pub fn print(&self, db: tsrs_ast::Db<'db>, options: tsrs_printer::PrinterOptions) -> String {
        let _scope = self.region.enter();
        let root = self.root().node;
        let file = is_source_file(root).then(|| root.as_source_file_p());
        tsrs_printer::new_printer(db, options, tsrs_printer::PrintHandlers::default(), None)
            .emit(root, file)
    }
}

impl<'db, 'tree> DecodedView<'db, 'tree> {
    pub fn kind(self) -> Kind {
        self.node.kind()
    }
    pub fn loc(self) -> TextRange {
        self.node.loc()
    }
    pub fn pos(self) -> TextPos {
        self.node.pos()
    }
    pub fn end(self) -> TextPos {
        self.node.end()
    }
    pub fn text(self) -> &'tree str {
        // Some compound names need to assemble their text.
        let _scope = self.tree.region.enter();
        self.node.text()
    }

    /// Only clients issuing a request for a decoded node need a reverse index.
    /// As with the bottom-up decoder, the highest index wins for a reused node.
    pub fn index(self) -> Option<usize> {
        let indices = self.tree.indices.get_or_init(|| {
            self.tree
                .nodes
                .iter()
                .enumerate()
                .filter_map(|(i, node)| node.map(|n| (n, i)))
                .collect()
        });
        indices.get(&self.node).copied()
    }

    pub fn for_each_child(self, visitor: &mut dyn FnMut(Self) -> bool) -> bool {
        self.node.for_each_child(&mut |node| visitor(self.tree.view(node)))
    }

    fn list(self, nodes: &'tree [P<'db, Node<'db>>]) -> impl ExactSizeIterator<Item = Self> {
        nodes.iter().map(move |&node| self.tree.view(node))
    }

    pub fn statements(self) -> impl ExactSizeIterator<Item = Self> {
        self.list(self.node.statements())
    }
    pub fn parameters(self) -> impl ExactSizeIterator<Item = Self> {
        self.list(self.node.parameters())
    }
    pub fn type_parameters(self) -> impl ExactSizeIterator<Item = Self> {
        self.list(self.node.type_parameters())
    }
    pub fn modifier_flags(self) -> ModifierFlags {
        self.node.modifier_flags()
    }
    pub fn name(self) -> Option<Self> {
        self.node.name().map(|n| self.tree.view(n))
    }
    pub fn expression(self) -> Option<Self> {
        self.node.expression().map(|n| self.tree.view(n))
    }
    pub fn initializer(self) -> Option<Self> {
        self.node.initializer().map(|n| self.tree.view(n))
    }
    pub fn type_node(self) -> Option<Self> {
        self.node.type_node().map(|n| self.tree.view(n))
    }
    pub fn module_specifier(self) -> Option<Self> {
        self.node.module_specifier().map(|n| self.tree.view(n))
    }
    pub fn import_clause(self) -> Option<Self> {
        self.node.import_clause().map(|n| self.tree.view(n))
    }
    pub fn phase_modifier(self) -> Kind {
        self.node.as_import_clause().phase_modifier()
    }

    pub fn variable_declarations(self) -> impl ExactSizeIterator<Item = Self> {
        self.list(
            self.node
                .as_variable_statement()
                .declaration_list()
                .as_variable_declaration_list()
                .declarations()
                .nodes(),
        )
    }
    #[must_use]
    pub fn tag_name(self) -> Self {
        self.tree.view(self.node.tag_name())
    }
    pub fn type_expression(self) -> Option<Self> {
        self.node.type_expression().map(|n| self.tree.view(n))
    }
    pub fn is_name_first(self) -> bool {
        self.node.as_jsdoc_parameter_or_property_tag().is_name_first
    }
    pub fn is_array_type(self) -> bool {
        self.node.as_jsdoc_type_literal().is_array_type()
    }
    pub fn jsdoc_property_tags(self) -> impl ExactSizeIterator<Item = Self> {
        self.list(self.node.as_jsdoc_type_literal().jsdoc_property_tags())
    }
    pub fn syntax_list_children(self) -> impl ExactSizeIterator<Item = Self> {
        self.list(self.node.as_syntax_list().children())
    }

    fn file(self) -> &'tree SourceFile<'db> {
        // Borrow the handle in the owning table. The usual root access
        // does not need to initialize the reverse index.
        let index = if self.tree.nodes[1] == Some(self.node) {
            1
        } else {
            self.index().expect("decoded source file record")
        };
        self.tree.nodes[index].as_ref().expect("validated node").as_source_file()
    }
    pub fn is_declaration_file(self) -> bool {
        self.file().is_declaration_file()
    }
    pub fn file_name(self) -> &'tree str {
        self.file().file_name()
    }
    pub fn path(self) -> &'tree str {
        &self.file().path().0
    }
    pub fn source_text(self) -> &'tree str {
        self.file().text()
    }
    pub fn script_kind(self) -> ScriptKind {
        self.file().script_kind()
    }
    pub fn utf8_to_utf16(self, position: u32) -> u32 {
        let _scope = self.tree.region.enter();
        self.file().get_position_map().utf8_to_utf16(position)
    }
    pub fn statements_loc(self) -> TextRange {
        self.file().statements.loc()
    }
    #[must_use]
    pub fn end_of_file_token(self) -> Self {
        self.tree.view(self.file().end_of_file_token)
    }
}

/// Construct the complete record table before exposing any node to the caller.
/// Failed decodes release the partial tree without invoking client code.
pub fn decode_nodes<'db>(
    db: tsrs_ast::Db<'db>,
    data: &[u8],
) -> Result<DecodedNode<'db>, DecodeError> {
    let region = Region::new(data.len().saturating_mul(4).clamp(4096, 64 << 20));
    let nodes = {
        let _scope = region.enter();
        let mut decoder = Decoder::new(data, NodeFactory::fresh(db))?;
        decoder.decode(db)?;
        decoder.nodes
    };
    Ok(DecodedNode { nodes, indices: std::cell::OnceCell::new(), region })
}

/// Go `DecodeSourceFile`.
pub fn decode_source_file<'db>(
    db: tsrs_ast::Db<'db>,
    data: &[u8],
) -> Result<DecodedNode<'db>, DecodeError> {
    let decoded = decode_nodes(db, data)?;
    if decoded.root().kind() != Kind::SourceFile {
        return Err(DecodeError::UnexpectedKind(decoded.root().kind()));
    }
    Ok(decoded)
}

pub(crate) struct Decoder<'db, 'a> {
    raw: &'a [u8],
    str_table: u32,
    str_data: u32,
    ext_data: u32,
    node_off: u32,
    node_count: usize,
    pub(crate) factory: NodeFactory<'db>,
    /// The string data section (`strData..extData`).
    all_string_data: &'a [u8],
    nodes: Vec<Option<P<'db, Node<'db>>>>,
    lists: Vec<Option<P<'db, NodeList<'db>>>>,
    is_list: Vec<bool>,
}

fn read_le32(data: &[u8], offset: usize) -> Option<u32> {
    let b = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// `Kind` from its wire value.
///
/// `Kind` is a fieldless enum with implicit, contiguous discriminants `0..Count` (generated by
/// tools/gen-ast/gen-flags.ts, same order as Go's iota), so every value below `Count` is a variant.
pub fn kind_from_u32(value: u32) -> Option<Kind> {
    if value < Kind::Count as u32 { Some(Kind::from_i16(value as i16)) } else { None }
}

impl<'db, 'a> Decoder<'db, 'a> {
    fn new(data: &'a [u8], factory: NodeFactory<'db>) -> Result<Decoder<'db, 'a>, DecodeError> {
        if data.len() < HEADER_SIZE {
            return Err(DecodeError::TooShort(data.len()));
        }
        let version = data[HEADER_OFFSET_METADATA + 3];
        if version != PROTOCOL_VERSION {
            return Err(DecodeError::UnsupportedVersion(version));
        }
        let rd = |o| read_le32(data, o).unwrap();
        let (str_table, str_data, ext_data, node_off) = (
            rd(HEADER_OFFSET_STRING_OFFSETS),
            rd(HEADER_OFFSET_STRING_DATA),
            rd(HEADER_OFFSET_EXTENDED_DATA),
            rd(HEADER_OFFSET_NODES),
        );
        let data_len = data.len() as u64;
        if [str_table, str_data, ext_data, node_off].iter().any(|&o| o as u64 > data_len) {
            return Err(DecodeError::InvalidHeader(format!(
                "offsets exceed data length ({data_len})"
            )));
        }
        if !(str_table <= str_data && str_data <= ext_data && ext_data <= node_off) {
            return Err(DecodeError::InvalidHeader(format!(
                "expected strTable <= strData <= extData <= nodeOff (got {str_table}, {str_data}, {ext_data}, {node_off})"
            )));
        }
        let node_count = (data.len() - node_off as usize) / NODE_SIZE;
        Ok(Decoder {
            raw: data,
            str_table,
            str_data,
            ext_data,
            node_off,
            node_count,
            factory,
            all_string_data: &data[str_data as usize..ext_data as usize],
            nodes: Vec::new(),
            lists: Vec::new(),
            is_list: Vec::new(),
        })
    }

    fn node_field(&self, i: usize, field: usize) -> u32 {
        // In bounds: i < node_count and node_count records fit after node_off.
        read_le32(self.raw, self.node_off as usize + i * NODE_SIZE + field).unwrap()
    }

    fn read_ext(&self, offset: u32, field: usize) -> Result<u32, DecodeError> {
        let at = self.ext_data as usize + offset as usize + field;
        if at + 4 > self.node_off as usize {
            return Err(DecodeError::InvalidExtendedData(format!(
                "offset {offset}+{field} out of range"
            )));
        }
        Ok(read_le32(self.raw, at).unwrap())
    }

    pub(crate) fn get_string(
        &self,
        db: tsrs_ast::Db<'db>,
        idx: u32,
    ) -> Result<&'db str, DecodeError> {
        Ok(alloc_str(db, &self.string_at(idx, false)?))
    }

    fn cooked_string(&self, db: tsrs_ast::Db<'db>, idx: u32) -> Result<&'db str, DecodeError> {
        Ok(alloc_str(db, &self.string_at(idx, true)?))
    }

    // String and template values may contain lone surrogates. Raw text, file
    // names and identifiers keep their original bytes whenever they are UTF-8.
    fn string_at(&self, idx: u32, cooked: bool) -> Result<std::borrow::Cow<'a, str>, DecodeError> {
        let off_base = u64::from(self.str_table) + u64::from(idx) * 4;
        if off_base + 8 > u64::from(self.str_data) {
            return Err(DecodeError::InvalidStringIndex(idx));
        }
        let start = read_le32(self.raw, off_base as usize).unwrap();
        let end = read_le32(self.raw, off_base as usize + 4).unwrap();
        if start > end || end as usize > self.all_string_data.len() {
            return Err(DecodeError::InvalidStringOffsets {
                index: idx,
                start,
                end,
                len: self.all_string_data.len(),
            });
        }
        let bytes = &self.all_string_data[start as usize..end as usize];
        if !cooked && let Ok(raw) = tsrs_core::utf8::basic::from_utf8(bytes) {
            return Ok(std::borrow::Cow::Borrowed(raw));
        }
        tsrs_core::stringutil::js_string_from_wtf8(bytes)
            .ok_or_else(|| DecodeError::InvalidString(format!("string {idx} is not UTF-8/WTF-8")))
    }

    /// Go `rootPositionMap`: the position map of the root source file's text, or `None` if the root is not a
    /// source file or its UTF-16 and UTF-8 offsets are identical.
    fn root_position_map(&self) -> Result<Option<PositionMap>, DecodeError> {
        if self.node_field(1, NODE_OFFSET_KIND) != Kind::SourceFile as u32 {
            return Ok(None);
        }
        // Go `readLE32` reads 0 out of range; the source file's own decoding reports a bad offset.
        let ext_off = self.ext_data as usize
            + (self.node_field(1, NODE_OFFSET_DATA) & NODE_DATA_STRING_INDEX_MASK) as usize;
        let text = self.string_at(read_le32(self.raw, ext_off).unwrap_or(0), false)?;
        let position_map =
            PositionMap::for_source(&text, matches!(text, std::borrow::Cow::Owned(_)));
        Ok((!position_map.is_ascii_only()).then_some(position_map))
    }

    /// Go `collectChildren`, additionally requiring every sibling link to point forward to a record whose parent
    /// is `i` (so the walk terminates and each record has exactly one parent).
    fn collect_children(&self, i: usize) -> Result<Vec<usize>, DecodeError> {
        let mut out = Vec::new();
        if i + 1 >= self.node_count {
            return Ok(out);
        }
        let first = i + 1;
        if self.node_field(first, NODE_OFFSET_PARENT) as usize != i {
            return Ok(out);
        }
        out.push(first);
        let mut cur = first;
        loop {
            let next = self.node_field(cur, NODE_OFFSET_NEXT) as usize;
            if next == 0 {
                break;
            }
            if next <= cur
                || next >= self.node_count
                || self.node_field(next, NODE_OFFSET_PARENT) as usize != i
            {
                return Err(DecodeError::InvalidTree(format!(
                    "bad sibling link {cur} -> {next} under {i}"
                )));
            }
            out.push(next);
            cur = next;
        }
        Ok(out)
    }

    fn decode(&mut self, db: tsrs_ast::Db<'db>) -> Result<(), DecodeError> {
        if self.node_count < 2 {
            return Err(DecodeError::NoNodes);
        }
        self.nodes = vec![None; self.node_count];
        self.lists = vec![None; self.node_count];
        self.is_list = vec![false; self.node_count];
        // Encoded positions are UTF-16 offsets into the root source file's text.
        let position_map = self.root_position_map()?;
        let text_pos = |pos: u32| match (&position_map, decode_text_pos(pos)) {
            // Go converts the mapped offset back to int32, so one past its range reads as negative.
            (Some(map), TextPos::Source(_)) => {
                decode_text_pos(map.utf16_to_utf8(i64::from(pos)) as u32)
            }
            (_, pos) => pos,
        };
        for i in (1..self.node_count).rev() {
            let kind = self.node_field(i, NODE_OFFSET_KIND);
            let pos = self.node_field(i, NODE_OFFSET_POS);
            let end = self.node_field(i, NODE_OFFSET_END);
            let data = self.node_field(i, NODE_OFFSET_DATA);
            let parent = self.node_field(i, NODE_OFFSET_PARENT) as usize;
            if i > 1 && parent >= i {
                return Err(DecodeError::InvalidTree(format!("node {i} has parent {parent}")));
            }
            let child_indices = self.collect_children(i)?;
            let trailing_comma = end == u32::MAX - 1;
            let loc = TextRange::from_text_pos(text_pos(pos), text_pos(end));
            if kind == SYNTAX_KIND_NODE_LIST {
                let nodes: Vec<P<'db, Node<'db>>> =
                    child_indices.iter().filter_map(|&ci| self.nodes[ci]).collect();
                if trailing_comma && let Some(last) = nodes.last() {
                    last.mark_trailing_comma();
                }
                let list = self.factory.new_node_list(nodes);
                list.loc.set(loc);
                self.lists[i] = Some(list);
                self.is_list[i] = true;
                continue;
            }
            let k = kind_from_u32(kind).ok_or(DecodeError::InvalidKind(kind))?;
            let node = self.create_node(db, k, data, &child_indices).map_err(|e| match e {
                DecodeError::InvalidTree(s) => {
                    DecodeError::InvalidTree(format!("at node {i} ({k:?}): {s}"))
                }
                e => e,
            })?;
            node.set_loc(loc);
            node.set_flags(NodeFlags::from_bits_retain(self.node_field(i, NODE_OFFSET_FLAGS)));
            if k == Kind::SourceFile {
                node.as_source_file()
                    .is_declaration_file
                    .set(node.flags().intersects(NodeFlags::Ambient));
            }
            self.nodes[i] = Some(node);
        }
        self.nodes[1]
            .map(|_| ())
            .ok_or_else(|| DecodeError::InvalidTree("root is a NodeList".into()))
    }

    fn create_node(
        &self,
        db: tsrs_ast::Db<'db>,
        kind: Kind,
        data: u32,
        child_indices: &[usize],
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let common_data = (data >> 24) & 0x3f;
        match data & NODE_DATA_TYPE_MASK {
            NODE_DATA_TYPE_STRING => self.create_string_node(db, kind, data, common_data),
            NODE_DATA_TYPE_EXTENDED_DATA => {
                self.create_extended_node(db, kind, data, child_indices, common_data)
            }
            NODE_DATA_TYPE_CHILDREN => {
                self.create_children_node(db, kind, data, child_indices, common_data)
            }
            _ => Err(DecodeError::InvalidTree(format!("reserved node data type for {kind:?}"))),
        }
    }

    // ── child accessors used by the generated factories ──

    pub(crate) fn node_at_opt(&self, ci: usize) -> Option<P<'db, Node<'db>>> {
        if ci == 0 { None } else { self.nodes[ci] }
    }

    pub(crate) fn list_at(&self, ci: usize) -> Option<P<'db, NodeList<'db>>> {
        if ci == 0 { None } else { self.lists[ci] }
    }

    pub(crate) fn modifier_list_at(&self, ci: usize) -> Option<P<'db, ModifierList<'db>>> {
        let list = self.list_at(ci)?;
        let mods = self.factory.new_modifier_list_from_slice(list.nodes());
        mods.list.loc.set(list.loc());
        Some(mods)
    }

    pub(crate) fn single_child(&self, child_indices: &[usize]) -> Option<P<'db, Node<'db>>> {
        self.nodes[*child_indices.first()?]
    }

    pub(crate) fn single_node_list_child(
        &self,
        child_indices: &[usize],
    ) -> Option<P<'db, NodeList<'db>>> {
        self.lists[*child_indices.first()?]
    }

    /// Go's generated decoder for a raw node list (`SyntaxList`, `JSDocTypeLiteral`): every child node in order. Go
    /// appends a missing one as nil; it is a decode error here, as for other required children.
    pub(crate) fn raw_node_list(
        &self,
        db: tsrs_ast::Db<'db>,
        child_indices: &[usize],
    ) -> Result<&'db [P<'db, Node<'db>>], DecodeError> {
        let nodes = child_indices
            .iter()
            .map(|&ci| from_node(self.nodes[ci]))
            .collect::<Result<Vec<P<'db, Node<'db>>>, DecodeError>>()?;
        Ok(alloc_slice(db, &nodes))
    }

    // ── hand-written extended data (Go decodeExtendedData_*) ──

    pub(crate) fn decode_extended_data_source_file(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        child_indices: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let off = data & NODE_DATA_STRING_INDEX_MASK;
        let text = self.string_at(self.read_ext(off, 0)?, false)?;
        let text_has_lone_surrogates = matches!(text, std::borrow::Cow::Owned(_));
        let text = alloc_str(db, &text);
        let file_name = self.get_string(db, self.read_ext(off, 4)?)?;
        let path = self.get_string(db, self.read_ext(off, 8)?)?;
        let language_variant = match self.read_ext(off, 12)? {
            0 => LanguageVariant::Standard,
            1 => LanguageVariant::JSX,
            v => {
                return Err(DecodeError::InvalidExtendedData(format!("languageVariant {v}")));
            }
        };
        let script_kind = match self.read_ext(off, 16)? {
            0 => ScriptKind::Unknown,
            1 => ScriptKind::JS,
            2 => ScriptKind::JSX,
            3 => ScriptKind::TS,
            4 => ScriptKind::TSX,
            6 => ScriptKind::JSON,
            v => return Err(DecodeError::InvalidExtendedData(format!("scriptKind {v}"))),
        };
        // pathkey.go:31 `TryPathKeyFromCanonical`
        if !path.is_empty() && !tspath::is_rooted_and_normalized(path) {
            return Err(DecodeError::InvalidSourceFilePath(path.to_string()));
        }
        if tspath::get_encoded_root_length(file_name) == tspath::EncodedRootLength::Relative
            || file_name != tspath::normalize_path(file_name)
        {
            return Err(DecodeError::InvalidSourceFileName(file_name.to_string()));
        }
        let parse_opts = read_le32(self.raw, HEADER_OFFSET_PARSE_OPTIONS).unwrap();
        let opts = SourceFileParseOptions {
            file_name: file_name.to_string(),
            path: tspath::Path(path.into()),
            external_module_indicator_options: ExternalModuleIndicatorOptions {
                jsx: parse_opts & 1 != 0,
                force: parse_opts & 2 != 0,
            },
        };
        let mut stmts = None;
        let mut end_of_file = None;
        for &ci in child_indices {
            if self.is_list[ci] {
                stmts = self.lists[ci];
            } else if let Some(n) = self.nodes[ci].filter(|n| n.kind() == Kind::EndOfFile) {
                end_of_file = Some(n);
            }
        }
        // Go passes a nil statements list when there is none; the Rust AST requires one.
        let stmts = stmts.unwrap_or_else(|| self.factory.new_node_list(Vec::new()));
        let end_of_file = end_of_file.unwrap_or_else(|| self.factory.new_token(Kind::EndOfFile));
        let node = self.factory.new_source_file(opts, text, stmts, end_of_file);
        let sf = node.as_source_file();
        sf.text_has_lone_surrogates.set(text_has_lone_surrogates);
        sf.language_variant.set(language_variant);
        sf.script_kind.set(script_kind);
        Ok(node)
    }

    fn ext_text_raw_flags(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
    ) -> Result<(&'db str, &'db str, TokenFlags), DecodeError> {
        let off = data & NODE_DATA_STRING_INDEX_MASK;
        Ok((
            self.cooked_string(db, self.read_ext(off, 0)?)?,
            self.get_string(db, self.read_ext(off, 4)?)?,
            TokenFlags::from_bits_retain(self.read_ext(off, 8)?),
        ))
    }

    fn ext_text_flags(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        cooked: bool,
    ) -> Result<(&'db str, TokenFlags), DecodeError> {
        let off = data & NODE_DATA_STRING_INDEX_MASK;
        Ok((
            alloc_str(db, &self.string_at(self.read_ext(off, 0)?, cooked)?),
            TokenFlags::from_bits_retain(self.read_ext(off, 4)?),
        ))
    }

    pub(crate) fn decode_extended_data_template_head(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, r, f) = self.ext_text_raw_flags(db, data)?;
        Ok(self.factory.new_template_head(t, r, f))
    }

    pub(crate) fn decode_extended_data_template_middle(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, r, f) = self.ext_text_raw_flags(db, data)?;
        Ok(self.factory.new_template_middle(t, r, f))
    }

    pub(crate) fn decode_extended_data_template_tail(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, r, f) = self.ext_text_raw_flags(db, data)?;
        Ok(self.factory.new_template_tail(t, r, f))
    }

    pub(crate) fn decode_extended_data_string_literal(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, f) = self.ext_text_flags(db, data, true)?;
        Ok(self.factory.new_string_literal(t, f))
    }

    pub(crate) fn decode_extended_data_numeric_literal(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, f) = self.ext_text_flags(db, data, false)?;
        Ok(self.factory.new_numeric_literal(t, f))
    }

    pub(crate) fn decode_extended_data_big_int_literal(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, f) = self.ext_text_flags(db, data, false)?;
        Ok(self.factory.new_big_int_literal(t, f))
    }

    pub(crate) fn decode_extended_data_regular_expression_literal(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, f) = self.ext_text_flags(db, data, false)?;
        Ok(self.factory.new_regular_expression_literal(t, f))
    }

    pub(crate) fn decode_extended_data_no_substitution_template_literal(
        &self,
        db: tsrs_ast::Db<'db>,
        data: u32,
        _: &[usize],
        _: u32,
    ) -> Result<P<'db, Node<'db>>, DecodeError> {
        let (t, f) = self.ext_text_flags(db, data, true)?;
        Ok(self.factory.new_no_substitution_template_literal(t, f))
    }
}

/// Go `childIterator`.
pub(crate) struct ChildIter<'a> {
    indices: &'a [usize],
    pos: usize,
}

impl<'a> ChildIter<'a> {
    pub(crate) fn new(indices: &'a [usize]) -> ChildIter<'a> {
        ChildIter { indices, pos: 0 }
    }

    pub(crate) fn next_if(&mut self, mask: u8, bit: u8) -> usize {
        if mask & (1 << bit) == 0 {
            return 0;
        }
        let Some(&ci) = self.indices.get(self.pos) else {
            return 0;
        };
        self.pos += 1;
        ci
    }
}

/// Converts a decoded child into a factory parameter: required children must be present (Go would store nil).
pub(crate) trait FromChild<T>: Sized {
    fn from_child(v: Option<T>) -> Result<Self, DecodeError>;
}
impl<T> FromChild<T> for Option<T> {
    fn from_child(v: Option<T>) -> Result<Self, DecodeError> {
        Ok(v)
    }
}
impl<'db> FromChild<P<'db, Node<'db>>> for P<'db, Node<'db>> {
    fn from_child(v: Option<P<'db, Node<'db>>>) -> Result<Self, DecodeError> {
        v.ok_or(DecodeError::MissingChild)
    }
}
impl<'db> FromChild<P<'db, NodeList<'db>>> for P<'db, NodeList<'db>> {
    fn from_child(v: Option<P<'db, NodeList<'db>>>) -> Result<Self, DecodeError> {
        v.ok_or(DecodeError::MissingChild)
    }
}
pub(crate) fn from_node<'db, R: FromChild<P<'db, Node<'db>>>>(
    v: Option<P<'db, Node<'db>>>,
) -> Result<R, DecodeError> {
    R::from_child(v)
}
pub(crate) fn from_list<'db, R: FromChild<P<'db, NodeList<'db>>>>(
    v: Option<P<'db, NodeList<'db>>>,
) -> Result<R, DecodeError> {
    R::from_child(v)
}

/// The Go zero value of a factory parameter the binary format does not carry (`goDefaultValue`); a required
/// child has none, so it is a decode error.
pub(crate) trait Absent: Sized {
    fn absent() -> Result<Self, DecodeError>;
}
macro_rules! absent_default {
    ($($t:ty),*) => {$(impl Absent for $t { fn absent() -> Result<Self, DecodeError> { Ok(<$t>::default()) } })*};
}
absent_default!(bool, Kind, TokenFlags, NodeFlags, &'static str);
impl<T> Absent for Option<T> {
    fn absent() -> Result<Self, DecodeError> {
        Ok(None)
    }
}
impl<T> Absent for &'static [T] {
    fn absent() -> Result<Self, DecodeError> {
        Ok(&[])
    }
}
impl<'db> Absent for P<'db, Node<'db>> {
    fn absent() -> Result<Self, DecodeError> {
        Err(DecodeError::MissingChild)
    }
}
impl<'db> Absent for P<'db, NodeList<'db>> {
    fn absent() -> Result<Self, DecodeError> {
        Err(DecodeError::MissingChild)
    }
}
pub(crate) fn absent<T: Absent>() -> Result<T, DecodeError> {
    T::absent()
}

/// Go `decodeNodeCommonData_SyntheticExpression` panics: the node is checker-internal and never decoded.
pub(crate) fn decode_node_common_data_synthetic_expression(
    _: u32,
) -> Result<(tsrs_ast::SyntheticTypeId, bool), DecodeError> {
    Err(DecodeError::Unsupported(Kind::SyntheticExpression))
}
