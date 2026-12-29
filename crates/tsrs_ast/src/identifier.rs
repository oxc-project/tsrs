// Identifier node data (written by hand; tools/gen-ast/gen-ast.ts skips it).
//
// A source token is normally a slice ending at the node's end. Compressed
// identifiers keep a typed handle to the file's slice and the length in six
// spare header bits. Other names retain their own slice. Neither form needs
// a process-wide registry or a particular flow node.

use tsrs_core::{OwnedCell, P, PackedStr, TextRange, undefined_text_range};

use crate::ast::{Node, NodeAlloc, NodeFactory, clone_node};
use crate::flow::FlowNode;
use crate::{NodeDataTag, NodeFlags};

/// A shared descriptor allocated with the source file. The parser can also
/// run without one, for example when parsing an isolated entity name.
#[derive(Clone, Copy, Default)]
pub struct IdentifierSource<'db>(Option<P<'db, &'db str>>);

impl<'db> tsrs_core::frozen::SharedValue for IdentifierSource<'db> {
    type Storage = tsrs_core::SharedCell<Option<P<'db, &'db str>>>;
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

impl<'db> IdentifierSource<'db> {
    pub fn new(db: crate::Db<'db>, text: &'db str) -> Self {
        Self(Some(P::new(db, text)))
    }
}

const STORED: u8 = 0;
const STORED_FIXED: u8 = 63;
// Preserve the range contract of the original 17-bit token length.
const FIXED_END_LIMIT: usize = (1 << 17) - 1;

trait IdentifierLayout<'db> {
    type Text: IdentifierText<'db>;
}

impl<'db> IdentifierLayout<'db> for u32 {
    type Text = P<'db, &'db str>;
}
impl<'db> IdentifierLayout<'db> for usize {
    type Text = PackedStr<'db>;
}

type Text<'db> = <tsrs_core::PKey as IdentifierLayout<'db>>::Text;

pub struct Identifier<'db> {
    flow: OwnedCell<Option<P<'db, FlowNode<'db>>>>,
    text: Text<'db>,
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(
        std::mem::size_of::<NodeAlloc<Identifier>>()
            == if tsrs_core::COMPRESSED_PTRS { 32 } else { 40 }
    );
};

#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<NodeAlloc<Identifier>>() <= 40);
};

trait IdentifierText<'db>: Sized {
    fn stored(db: crate::Db<'db>, text: &'db str) -> Self;
    fn source(db: crate::Db<'db>, file: P<'db, &'db str>, text: &'db str) -> (Self, u8);
    fn read(&self, node: &Node<'db>) -> &'db str;
    fn len(&self, node: &Node<'db>) -> usize;
}

impl<'db> IdentifierText<'db> for P<'db, &'db str> {
    #[inline]
    fn stored(db: crate::Db<'db>, text: &'db str) -> Self {
        P::new(db, text)
    }

    #[inline]
    fn source(db: crate::Db<'db>, file: P<'db, &'db str>, text: &'db str) -> (Self, u8) {
        if (1..usize::from(STORED_FIXED)).contains(&text.len()) {
            (file, text.len() as u8)
        } else {
            (Self::stored(db, text), STORED_FIXED)
        }
    }

    #[inline]
    fn read(&self, node: &Node<'db>) -> &'db str {
        let tag = node.identifier_text_tag();
        let text = *self.get();
        if tag == STORED || tag == STORED_FIXED {
            return text;
        }
        let end = node.end().expect_source("source identifiers have source positions") as usize;
        &text[end - tag as usize..end]
    }

    #[inline]
    fn len(&self, node: &Node<'db>) -> usize {
        let tag = node.identifier_text_tag();
        if tag == STORED || tag == STORED_FIXED { self.get().len() } else { tag as usize }
    }
}

// A plain pointer occupies a full word. Use that word for the actual text.
impl<'db> IdentifierText<'db> for PackedStr<'db> {
    #[inline]
    fn stored(db: crate::Db<'db>, text: &'db str) -> Self {
        Self::new(db, text)
    }

    #[inline]
    fn source(db: crate::Db<'db>, _: P<'db, &'db str>, text: &'db str) -> (Self, u8) {
        (Self::new(db, text), STORED_FIXED)
    }

    #[inline]
    fn read(&self, _: &Node<'db>) -> &'db str {
        self.as_str()
    }

    #[inline]
    fn len(&self, _: &Node<'db>) -> usize {
        self.as_str().len()
    }
}

impl<'db> Identifier<'db> {
    pub(crate) fn clone_node(
        &self,
        node: P<'db, Node<'db>>,
        f: &NodeFactory<'db>,
    ) -> P<'db, Node<'db>> {
        clone_node(f.new_identifier(self.text.read(&node)), node, &f.hooks)
    }
}

/// A checked view of an identifier. Keep its node so text decoding has the
/// source range and the identifier payload stays reachable through the header.
#[derive(Clone, Copy)]
pub struct IdentifierRef<'db, 'a>(&'a Node<'db>);

impl<'db> Node<'db> {
    #[inline]
    pub(crate) fn try_identifier(&self) -> Option<IdentifierRef<'db, '_>> {
        (self.data_tag() == NodeDataTag::Identifier).then_some(IdentifierRef(self))
    }
}

impl<'db, 'a> IdentifierRef<'db, 'a> {
    #[inline]
    fn data(self) -> &'a Identifier<'db> {
        self.0.payload::<Identifier<'db>>()
    }

    #[inline]
    pub fn text(self) -> &'db str {
        self.data().text.read(self.0)
    }

    #[inline]
    pub fn text_len(self) -> usize {
        IdentifierText::len(&self.data().text, self.0)
    }

    #[inline]
    pub(crate) fn flow_node(self) -> Option<P<'db, FlowNode<'db>>> {
        self.data().flow.get()
    }

    #[inline]
    pub(crate) fn set_flow_node(self, flow: Option<P<'db, FlowNode<'db>>>) {
        self.data().flow.set(flow);
    }
}

impl<'db> NodeFactory<'db> {
    pub fn new_identifier(&self, text: &'db str) -> P<'db, Node<'db>> {
        self.text_count.set(self.text_count.get() + 1);
        self.new_stored_identifier(text, undefined_text_range(), NodeFlags::None)
    }

    // NewToken(Identifier) makes a zero-valued Identifier without counting text.
    pub(crate) fn new_identifier_token(
        &self,
        loc: TextRange,
        flags: NodeFlags,
    ) -> P<'db, Node<'db>> {
        self.new_stored_identifier("", loc, flags)
    }

    fn new_stored_identifier(
        &self,
        text: &'db str,
        loc: TextRange,
        flags: NodeFlags,
    ) -> P<'db, Node<'db>> {
        let text = Text::stored(self.db, text);
        self.new_identifier_node(
            Identifier { text, flow: OwnedCell::new(None) },
            STORED,
            loc,
            flags,
        )
    }

    /// Keep the source range end fixed when the text is the original token slice.
    pub fn new_source_identifier(
        &self,
        text: &'db str,
        source: IdentifierSource<'db>,
        loc: TextRange,
    ) -> P<'db, Node<'db>> {
        self.new_source_identifier_with_flags(text, source, loc, NodeFlags::None)
    }

    /// Initialize the parser's context and error flags before publishing the leaf.
    pub fn new_source_identifier_with_flags(
        &self,
        text: &'db str,
        source: IdentifierSource<'db>,
        loc: TextRange,
        flags: NodeFlags,
    ) -> P<'db, Node<'db>> {
        let end = loc.end().expect_source("source identifiers have source positions") as usize;
        self.text_count.set(self.text_count.get() + 1);
        if let Some(file) = source.0
            && text.len() <= FIXED_END_LIMIT
            && end <= file.get().len()
            && text.len() <= end
            && std::ptr::eq(file.get().as_ptr().wrapping_add(end - text.len()), text.as_ptr())
        {
            let (text, tag) = Text::source(self.db, file, text);
            return self.new_identifier_node(
                Identifier { text, flow: OwnedCell::new(None) },
                tag,
                loc,
                flags,
            );
        }
        self.new_stored_identifier(text, loc, flags)
    }
}

/// `Node::set_loc` of an identifier to a range with another end.
#[cold]
pub(crate) fn check_source_identifier_loc(node: &Node<'_>, loc: TextRange) {
    assert!(
        node.identifier_text_tag() == STORED,
        "the range end of identifier {:?} cannot change ({:?} -> {:?})",
        node.as_identifier().text(),
        node.end(),
        loc.end()
    );
}
