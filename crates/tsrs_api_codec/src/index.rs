//! Immutable API records. Only construction reads the AST. Even a subtree
//! assembled from several temporary regions owns all its child links.

use std::num::NonZeroU32;
use std::sync::Arc;

use tsrs_ast::ApiFileVersion;
use tsrs_ast::{Kind, Node, NodeFlags, NodeId, SourceFile, get_assigned_raw_node_id, get_node_id};
use tsrs_core::{P, TextRange, binary_search_unique_func};

use crate::encoder::{SourceVisitor, sorted_node_indices};

/// Temporary state of the encoder walk. Ownership of the graph is only
/// required until construction of the immutable index finishes.
pub struct Records<'db> {
    nodes: Vec<Option<P<'db, Node<'db>>>>,
    last: Vec<u32>,
    attachments: Vec<usize>,
}

impl Records<'_> {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            nodes: Vec::with_capacity(capacity),
            last: Vec::with_capacity(capacity),
            attachments: Vec::new(),
        }
    }
}

impl<'db> SourceVisitor<'db> for Records<'db> {
    fn record(&mut self, node: Option<P<'db, Node<'db>>>) {
        self.nodes.push(node);
        self.last.push(0);
    }

    fn attachment(&mut self) {
        self.attachments.push(self.nodes.len());
    }

    fn finish(&mut self, index: u32) {
        self.last[index as usize] =
            u32::try_from(self.nodes.len() - 1).expect("encoder index exceeds uint32");
    }
}

struct Record {
    raw_id: u32,
    kind: Kind,
    loc: TextRange,
    flags: NodeFlags,
    // Records are in preorder. The next sibling follows this subtree,
    // including any attached JSDoc.
    last: u32,
    attachment: bool,
    type_first: bool,
}

const _: () = assert!(std::mem::size_of::<Option<Record>>() == 24);

struct NodeIndexData {
    source_id: Option<NodeId>,
    nodes: Vec<Option<Record>>,
    sorted: Vec<NonZeroU32>,
}

impl NodeIndexData {
    fn record(&self, index: NonZeroU32) -> &Record {
        self.nodes[index.get() as usize].as_ref().expect("validated node index")
    }

    fn index(&self, id: NodeId) -> Option<NonZeroU32> {
        let (i, found) = binary_search_unique_func(&self.sorted, |_, &index| {
            NodeId::from_raw(self.record(index).raw_id).cmp(&id)
        });
        found.then(|| self.sorted[i])
    }
}

/// A view borrows one immutable table. The same AST node can occur several
/// times in the table, or in different encodings of the same source.
#[derive(Clone, Copy)]
pub struct NodeView<'table> {
    data: &'table NodeIndexData,
    index: NonZeroU32,
}

impl PartialEq for NodeView<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for NodeView<'_> {}

impl std::fmt::Debug for NodeView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeView").field("kind", &self.kind()).field("loc", &self.loc()).finish()
    }
}

impl<'table> NodeView<'table> {
    pub fn kind(self) -> Kind {
        self.data.record(self.index).kind
    }

    pub fn loc(self) -> TextRange {
        self.data.record(self.index).loc
    }

    pub fn flags(self) -> NodeFlags {
        self.data.record(self.index).flags
    }

    pub fn id(self) -> NodeId {
        NodeId::from_raw(self.data.record(self.index).raw_id)
    }

    pub fn is(self, id: NodeId) -> bool {
        self.id() == id
    }

    /// Ordinary AST order, independent of list and `JSDoc` wire records.
    pub fn for_each_child(self, mut visit: impl FnMut(NodeView<'table>) -> bool) -> bool {
        let parent = self.data.record(self.index);
        let mut last = self.index.get();
        let mut children = std::iter::from_fn(|| {
            while last < parent.last {
                last += 1;
                let Some(child) = &self.data.nodes[last as usize] else {
                    // A list contributes its elements in ordinary AST order.
                    continue;
                };
                if child.attachment {
                    last = parent.last;
                    break;
                }
                let index = NonZeroU32::new(last)?;
                last = child.last;
                return Some(Self { data: self.data, index });
            }
            None
        });
        if parent.type_first {
            // The encoder always writes tag name, name, type. The source
            // may have written the type before the parameter/property name.
            let tag = children.next();
            let name = children.next();
            let ty = children.next();
            if [tag, ty, name].into_iter().flatten().any(&mut visit) {
                return true;
            }
        }
        children.any(visit)
    }

    /// Go's canonical occurrence, or zero for a node outside this table.
    pub fn index_in(self, table: &NodeIndexTable) -> u32 {
        table.get_index(self.id())
    }

    pub fn handle(self, table: &NodeIndexTable, file: &SourceFile<'_>) -> String {
        crate::handle::node_handle(table, file, self)
    }
}

/// A cache entry never keeps the parse region alive. A different parse of
/// identical text has its own root ID and cannot reopen this entry.
pub struct CachedNodeIndexTable {
    data: Arc<NodeIndexData>,
    owner: std::sync::Weak<ApiFileVersion>,
}

impl CachedNodeIndexTable {
    pub fn for_file(&self, file: &SourceFile<'_>) -> Option<NodeIndexTable> {
        let owner = self.owner.upgrade()?;
        if tsrs_ast::get_assigned_raw_node_id(file.as_node()) != self.data.nodes[1].as_ref()?.raw_id
            || !Arc::ptr_eq(&owner, file.api_version())
            || file.api_node_id() != self.data.source_id?
        {
            return None;
        }
        Some(NodeIndexTable { data: Arc::clone(&self.data), owner: Some(owner) })
    }
}

/// Go `NodeIndexTable`. A full-file table holds a version for cache
/// lifetime compatibility. No lookup relies on that lease for memory safety.
pub struct NodeIndexTable {
    data: Arc<NodeIndexData>,
    owner: Option<Arc<ApiFileVersion>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeIndexError {
    OutOfRange,
    NotNode,
}

impl NodeIndexTable {
    pub(crate) fn new<'db>(records: Records<'db>, file: Option<&SourceFile<'db>>) -> Self {
        let Records { nodes, last, attachments } = records;
        let root = nodes[1].expect("encoder record 1 is the root");
        let source = file.filter(|file| file.as_node() == root);
        let owner = source.map(|file| Arc::clone(file.api_version()));
        // The Go sort must assign lazy IDs in comparison order. An isolated
        // root is the only node that might never participate in a comparison.
        let sorted = sorted_node_indices(&nodes);
        let _ = get_node_id(root);
        let mut nodes: Vec<_> = nodes
            .into_iter()
            .zip(last)
            .map(|(node, last)| {
                node.map(|node| {
                    let kind = node.kind();
                    let type_first =
                        matches!(kind, Kind::JSDocParameterTag | Kind::JSDocPropertyTag) && {
                            let tag = node.as_jsdoc_parameter_or_property_tag();
                            !tag.is_name_first && tag.type_expression.is_some()
                        };
                    let mut raw_id = get_assigned_raw_node_id(node);
                    if raw_id == 0 {
                        get_node_id(node);
                        raw_id = get_assigned_raw_node_id(node);
                    }
                    Record {
                        raw_id,
                        kind,
                        loc: node.loc(),
                        flags: node.flags(),
                        last,
                        attachment: false,
                        type_first,
                    }
                })
            })
            .collect();
        for index in attachments {
            nodes[index].as_mut().expect("attached JSDoc node").attachment = true;
        }
        let data = NodeIndexData { source_id: source.map(SourceFile::api_node_id), nodes, sorted };
        Self { data: Arc::new(data), owner }
    }

    pub(crate) fn source_id(&self) -> Option<NodeId> {
        self.data.source_id
    }

    /// Release the optional source version. An owned snapshot can still answer
    /// every lookup, but cannot reopen or register a live-source cache entry.
    #[must_use]
    pub fn into_detached(mut self) -> Self {
        self.owner = None;
        self
    }

    pub fn cache(&self, on_free: impl FnOnce() + Send + 'static) -> Option<CachedNodeIndexTable> {
        let owner = self.owner.as_ref()?;
        let cached =
            CachedNodeIndexTable { data: Arc::clone(&self.data), owner: Arc::downgrade(owner) };
        owner.on_expire(on_free);
        Some(cached)
    }

    /// Go `GetIndex`. Accept an ID so even an expired input can be checked
    /// without borrowing or dereferencing its original graph.
    pub fn get_index(&self, id: NodeId) -> u32 {
        self.data.index(id).map_or(0, NonZeroU32::get)
    }

    /// Index zero is the nil sentinel. `NodeList` records have no node.
    pub fn checked_node(&self, index: u32) -> Result<NodeView<'_>, NodeIndexError> {
        let index = NonZeroU32::new(index).ok_or(NodeIndexError::OutOfRange)?;
        self.data
            .nodes
            .get(index.get() as usize)
            .ok_or(NodeIndexError::OutOfRange)?
            .as_ref()
            .ok_or(NodeIndexError::NotNode)?;
        Ok(NodeView { data: &self.data, index })
    }

    pub fn node(&self, index: u32) -> Option<NodeView<'_>> {
        self.checked_node(index).ok()
    }

    #[expect(
        clippy::len_without_is_empty,
        reason = "Index zero is reserved; the table is never empty."
    )]
    pub fn len(&self) -> usize {
        self.data.nodes.len()
    }
}
