// Identifier node data (written by hand; tools/gen-ast/gen-ast.ts skips it).
//
// A source token is normally a slice ending at the node's end. Short names
// keep a typed handle to the file's slice and the length in six
// spare header bits. Other names retain their own slice. Neither form needs
// a process-wide registry or a particular flow node.

use tsrs_core::{OwnedCell, P, TextRange, undefined_text_range};

use crate::NodeFlags;
use crate::ast::{Node, NodeFactory, clone_node};
use crate::flow::FlowNode;

/// A shared descriptor allocated with the source file. The parser can also
/// run without one, for example when parsing an isolated entity name.
#[derive(Clone, Copy, Default)]
pub struct IdentifierSource<'db>(pub(crate) Option<Text<'db>>);

impl<'db> tsrs_core::frozen::SharedValue for IdentifierSource<'db> {
    type Storage = tsrs_core::SharedCell<Option<Text<'db>>>;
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
        Self(Some(Text::stored(db, text)))
    }
}

const STORED: u8 = 0;
const STORED_FIXED: u8 = 63;
// Preserve the range contract of the original 17-bit token length.
const FIXED_END_LIMIT: usize = (1 << 17) - 1;

// The source and the latest binding are shared by identifiers from one file.
// The cache only saves allocations. A miss creates another immutable pairing,
// so rebinding one name never changes the meaning of an earlier view.
#[doc(hidden)]
pub struct IdentifierSourceData<'db> {
    pub(crate) text: &'db str,
    pub(crate) db: crate::Db<'db>,
    recent: tsrs_core::SharedCell<Option<P<'db, Binding<'db>>>>,
}

struct Binding<'db> {
    file: P<'db, IdentifierSourceData<'db>>,
    flow: P<'db, FlowNode<'db>>,
}

type Link<'db> = tsrs_core::ptr::PointerPair<'db, IdentifierSourceData<'db>, Binding<'db>>;
type Text<'db> = P<'db, IdentifierSourceData<'db>>;

pub struct Identifier<'db> {
    link: OwnedCell<Link<'db>>,
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<Identifier>() == std::mem::size_of::<usize>());
};

impl<'db> Identifier<'db> {
    #[inline]
    fn new(text: Text<'db>) -> Self {
        Self { link: OwnedCell::new(Link::Direct(Some(text))) }
    }
    #[inline]
    fn source(&self) -> Text<'db> {
        match self.link.get() {
            Link::Direct(Some(file)) => file,
            Link::Indirect(pair) => pair.file,
            Link::Direct(None) => unreachable!(),
        }
    }
    #[inline]
    fn flow(&self) -> Option<P<'db, FlowNode<'db>>> {
        match self.link.get() {
            Link::Direct(_) => None,
            Link::Indirect(pair) => Some(pair.flow),
        }
    }
    #[inline]
    fn set_flow(&self, flow: Option<P<'db, FlowNode<'db>>>) {
        let file = self.source();
        let Some(flow) = flow else {
            self.link.set(Link::Direct(Some(file)));
            return;
        };
        let source = file.into_ref();
        let pair = if let Some(previous) = source.recent.get()
            && previous.flow == flow
        {
            previous
        } else {
            let pair = P::new(source.db, Binding { file, flow });
            if !tsrs_core::sharedgraph::COMPILED_IN {
                source.recent.set(Some(pair));
            }
            pair
        };
        self.link.set(Link::Indirect(pair));
    }
}

trait IdentifierText<'db>: Sized {
    fn stored(db: crate::Db<'db>, text: &'db str) -> Self;
    fn source(db: crate::Db<'db>, file: Text<'db>, text: &'db str) -> (Self, u8);
    fn read(&self, node: &Node<'db>) -> &'db str;
    fn len(&self, node: &Node<'db>) -> usize;
}

impl<'db> IdentifierText<'db> for Text<'db> {
    #[inline]
    fn stored(db: crate::Db<'db>, text: &'db str) -> Self {
        P::new(db, IdentifierSourceData { text, db, recent: tsrs_core::SharedCell::new(None) })
    }

    #[inline]
    fn source(db: crate::Db<'db>, file: Text<'db>, text: &'db str) -> (Self, u8) {
        if (1..usize::from(STORED_FIXED)).contains(&text.len()) {
            (file, text.len() as u8)
        } else {
            (Self::stored(db, text), STORED_FIXED)
        }
    }

    #[inline]
    fn read(&self, node: &Node<'db>) -> &'db str {
        let tag = node.identifier_text_tag();
        let text = self.text;
        if tag == STORED || tag == STORED_FIXED {
            return text;
        }
        let end = node.end().expect_source("source identifiers have source positions") as usize;
        &text[end - tag as usize..end]
    }

    #[inline]
    fn len(&self, node: &Node<'db>) -> usize {
        let tag = node.identifier_text_tag();
        if tag == STORED || tag == STORED_FIXED { self.text.len() } else { tag as usize }
    }
}

impl<'db> Identifier<'db> {
    pub(crate) fn clone_node(
        &self,
        node: P<'db, Node<'db>>,
        f: &NodeFactory<'db>,
    ) -> P<'db, Node<'db>> {
        clone_node(f.new_identifier(self.source().read(&node)), node, f)
    }
}

/// A checked identifier view. Text decoding also needs its source range.
#[derive(Clone, Copy)]
pub struct IdentifierRef<'db, 'a>(&'a Node<'db>, &'a Identifier<'db>);

impl<'db> Node<'db> {
    #[inline]
    pub(crate) fn try_identifier(&self) -> Option<IdentifierRef<'db, '_>> {
        self.try_payload().map(|data| IdentifierRef(self, data))
    }
}

impl<'db, 'a> IdentifierRef<'db, 'a> {
    #[inline]
    fn data(self) -> &'a Identifier<'db> {
        self.1
    }

    #[inline]
    pub fn text(self) -> &'db str {
        self.data().source().read(self.0)
    }

    #[inline]
    pub fn text_len(self) -> usize {
        IdentifierText::len(&self.data().source(), self.0)
    }

    #[inline]
    pub(crate) fn flow_node(self) -> Option<P<'db, FlowNode<'db>>> {
        self.data().flow()
    }

    #[inline]
    pub(crate) fn set_flow_node(self, flow: Option<P<'db, FlowNode<'db>>>) {
        self.data().set_flow(flow);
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
        self.new_identifier_node(Identifier::new(text), STORED, loc, flags)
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
            && end <= file.text.len()
            && text.len() <= end
            && std::ptr::eq(file.text.as_ptr().wrapping_add(end - text.len()), text.as_ptr())
        {
            let (text, tag) = Text::source(self.db, file, text);
            return self.new_identifier_node(Identifier::new(text), tag, loc, flags);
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
