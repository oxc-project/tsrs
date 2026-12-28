// Identifier node data (written by hand; tools/gen-ast/gen-ast.ts skips it).
//
// A source token is normally a slice ending at the node's end. Compressed
// identifiers keep a typed handle to the file's slice and the length in six
// spare header bits. Other names retain their own slice. Neither form needs
// a process-wide registry or a particular flow node.

use tsrs_core::{OwnedCell, P, PackedStr, TextRange, undefined_text_range};

use crate::NodeDataTag;
use crate::ast::{Node, NodeAlloc, NodeFactory, clone_node};
use crate::flow::FlowNode;

/// A shared descriptor allocated with the source file. The parser can also
/// run without one, for example when parsing an isolated entity name.
#[derive(Clone, Copy, Default)]
pub struct IdentifierSource(Option<P<&'static str>>);

impl tsrs_core::frozen::SharedValue for IdentifierSource {
    type Storage = tsrs_core::SharedCell<Option<P<&'static str>>>;
    fn store_new(self) -> Self::Storage {
        tsrs_core::SharedCell::new(self.0)
    }
    fn load_from(cell: &Self::Storage) -> Self {
        Self(cell.get())
    }
    fn store_into(self, cell: &Self::Storage) {
        cell.set(self.0);
    }
    fn swap_into(self, cell: &Self::Storage) -> Self {
        Self(cell.replace(self.0))
    }
}

impl IdentifierSource {
    pub fn new(text: &'static str) -> Self {
        Self(Some(P::new(text)))
    }
}

const STORED: u8 = 0;
const STORED_FIXED: u8 = 63;
// Preserve the range contract of the original 17-bit token length.
const FIXED_END_LIMIT: usize = (1 << 17) - 1;

trait IdentifierLayout {
    type Text: IdentifierText;
}

impl IdentifierLayout for u32 {
    type Text = P<&'static str>;
}
impl IdentifierLayout for usize {
    type Text = PackedStr;
}

type Text = <tsrs_core::PKey as IdentifierLayout>::Text;

pub struct Identifier {
    flow: OwnedCell<Option<P<FlowNode>>>,
    text: Text,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<NodeAlloc<Identifier>>()
        == if tsrs_core::COMPRESSED_PTRS { 32 } else { 40 }
);

#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<NodeAlloc<Identifier>>() <= 40);

trait IdentifierText: Copy {
    fn stored(text: &'static str, scratch: bool) -> Self;
    fn source(file: P<&'static str>, text: &'static str, scratch: bool) -> (Self, u8);
    fn read(self, node: &Node) -> &'static str;
    fn len(self, node: &Node) -> usize;
}

impl IdentifierText for P<&'static str> {
    #[inline]
    fn stored(text: &'static str, scratch: bool) -> Self {
        P::new_in(scratch, text)
    }

    #[inline]
    fn source(file: P<&'static str>, text: &'static str, scratch: bool) -> (Self, u8) {
        if (1..usize::from(STORED_FIXED)).contains(&text.len()) {
            (file, text.len() as u8)
        } else {
            (Self::stored(text, scratch), STORED_FIXED)
        }
    }

    #[inline]
    fn read(self, node: &Node) -> &'static str {
        let tag = node.identifier_text_tag();
        let text = *self.get();
        if tag == STORED || tag == STORED_FIXED {
            return text;
        }
        let end = node.end().expect_source("source identifiers have source positions") as usize;
        &text[end - tag as usize..end]
    }

    #[inline]
    fn len(self, node: &Node) -> usize {
        let tag = node.identifier_text_tag();
        if tag == STORED || tag == STORED_FIXED { self.get().len() } else { tag as usize }
    }
}

// A plain pointer occupies a full word. Use that word for the actual text.
impl IdentifierText for PackedStr {
    #[inline]
    fn stored(text: &'static str, _: bool) -> Self {
        Self::new(text)
    }

    #[inline]
    fn source(_: P<&'static str>, text: &'static str, _: bool) -> (Self, u8) {
        (Self::new(text), STORED_FIXED)
    }

    #[inline]
    fn read(self, _: &Node) -> &'static str {
        self.as_str()
    }

    #[inline]
    fn len(self, _: &Node) -> usize {
        self.as_str().len()
    }
}

impl Identifier {
    pub(crate) fn clone_node(&self, node: P<Node>, f: &NodeFactory) -> P<Node> {
        clone_node(f.new_identifier(self.text.read(&node)), node, &f.hooks)
    }
}

/// A checked view of an identifier. Keep its node so text decoding has the
/// source range and the identifier payload stays reachable through the header.
#[derive(Clone, Copy)]
pub struct IdentifierRef<'a>(&'a Node);

impl Node {
    #[inline]
    pub(crate) fn try_identifier(&self) -> Option<IdentifierRef<'_>> {
        (self.data_tag() == NodeDataTag::Identifier).then_some(IdentifierRef(self))
    }
}

impl<'a> IdentifierRef<'a> {
    #[inline]
    fn data(self) -> &'a Identifier {
        self.0.payload::<Identifier>()
    }

    #[inline]
    pub fn text(self) -> &'static str {
        self.data().text.read(self.0)
    }

    #[inline]
    pub fn text_len(self) -> usize {
        IdentifierText::len(self.data().text, self.0)
    }

    #[inline]
    pub(crate) fn flow_node(self) -> Option<P<FlowNode>> {
        self.data().flow.get()
    }

    #[inline]
    pub(crate) fn set_flow_node(self, flow: Option<P<FlowNode>>) {
        self.data().flow.set(flow);
    }
}

impl NodeFactory {
    pub fn new_identifier(&self, text: &'static str) -> P<Node> {
        self.text_count.set(self.text_count.get() + 1);
        self.new_stored_identifier(text, undefined_text_range())
    }

    // NewToken(Identifier) makes a zero-valued Identifier without counting text.
    pub(crate) fn new_identifier_token(&self) -> P<Node> {
        self.new_stored_identifier("", undefined_text_range())
    }

    fn new_stored_identifier(&self, text: &'static str, loc: TextRange) -> P<Node> {
        let text = Text::stored(text, self.is_scratch());
        self.new_identifier_node(Identifier { text, flow: OwnedCell::new(None) }, STORED, loc)
    }

    /// Keep the source range end fixed when the text is the original token slice.
    pub fn new_source_identifier(
        &self,
        text: &'static str,
        source: IdentifierSource,
        loc: TextRange,
    ) -> P<Node> {
        let end = loc.end().expect_source("source identifiers have source positions") as usize;
        self.text_count.set(self.text_count.get() + 1);
        if let Some(file) = source.0
            && text.len() <= FIXED_END_LIMIT
            && end <= file.get().len()
            && text.len() <= end
            && std::ptr::eq(file.get().as_ptr().wrapping_add(end - text.len()), text.as_ptr())
        {
            let (text, tag) = Text::source(file, text, self.is_scratch());
            return self.new_identifier_node(
                Identifier { text, flow: OwnedCell::new(None) },
                tag,
                loc,
            );
        }
        self.new_stored_identifier(text, loc)
    }
}

/// `Node::set_loc` of an identifier to a range with another end.
#[cold]
pub(crate) fn check_source_identifier_loc(node: &Node, loc: TextRange) {
    assert!(
        node.identifier_text_tag() == STORED,
        "the range end of identifier {:?} cannot change ({:?} -> {:?})",
        node.as_identifier().text(),
        node.end(),
        loc.end()
    );
}
