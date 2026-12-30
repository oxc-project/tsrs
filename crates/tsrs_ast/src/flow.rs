#![forbid(unsafe_code)]

use bitflags::bitflags;
use tsrs_core::{OwnedCell, P, PKey};

use crate::ast::{Node, new_node};
use crate::kind::Kind;

// Only optional accesses need both pointers. Keep the immutable token
// beside its own flow cell so rebinding cannot lose the syntax.
#[derive(Default)]
pub(crate) struct FlowSlot<'db>(OwnedCell<FlowLink<'db>>);
type FlowLink<'db> = tsrs_core::ptr::PointerPair<'db, FlowNode<'db>, OptionalAccess<'db>>;

#[doc(hidden)]
pub struct OptionalAccess<'db> {
    token: P<'db, Node<'db>>,
    flow: OwnedCell<Option<P<'db, FlowNode<'db>>>>,
}

impl<'db> FlowSlot<'db> {
    #[inline]
    pub(crate) fn access(db: crate::Db<'db>, token: Option<P<'db, Node<'db>>>) -> Self {
        let Some(token) = token else { return Self::default() };
        let access = crate::store(db, OptionalAccess { token, flow: OwnedCell::default() });
        Self(OwnedCell::new(FlowLink::Indirect(access)))
    }

    #[inline]
    pub(crate) fn token(&self) -> Option<P<'db, Node<'db>>> {
        match self.0.get() {
            FlowLink::Direct(_) => None,
            FlowLink::Indirect(access) => Some(access.token),
        }
    }
    #[inline]
    pub(crate) fn get(&self) -> Option<P<'db, FlowNode<'db>>> {
        match self.0.get() {
            FlowLink::Direct(flow) => flow,
            FlowLink::Indirect(access) => access.flow.get(),
        }
    }
    #[inline]
    pub(crate) fn set(&self, flow: Option<P<'db, FlowNode<'db>>>) {
        match self.0.get() {
            FlowLink::Direct(_) => self.0.set(FlowLink::Direct(flow)),
            FlowLink::Indirect(access) => access.flow.set(flow),
        }
    }
}

// FlowFlags

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct FlowFlags: u32 {
        const None = 0;
        const Unreachable = 1 << 0; // Unreachable code
        const Start = 1 << 1; // Start of flow graph
        const BranchLabel = 1 << 2; // Non-looping junction
        const LoopLabel = 1 << 3; // Looping junction
        const Assignment = 1 << 4; // Assignment
        const TrueCondition = 1 << 5; // Condition known to be true
        const FalseCondition = 1 << 6; // Condition known to be false
        const SwitchClause = 1 << 7; // Switch statement clause
        const ArrayMutation = 1 << 8; // Potential array mutation
        const Call = 1 << 9; // Potential assertion call
        const ReduceLabel = 1 << 10; // Temporarily reduce antecedents of label
        const Referenced = 1 << 11; // Referenced as antecedent once
        const Shared = 1 << 12; // Referenced as antecedent more than once
        const Label = Self::BranchLabel.bits() | Self::LoopLabel.bits();
        const Condition = Self::TrueCondition.bits() | Self::FalseCondition.bits();
    }
}

// FlowNode

// Predecessor storage is independent of the identifier text and of changes to flow flags.
pub struct FlowNode<'db> {
    pub node: OwnedCell<Option<P<'db, Node<'db>>>>,
    links: Links<'db>,
}

pub struct FlowNodeFlags {
    pub flags: OwnedCell<FlowFlags>,
}

impl std::ops::Deref for FlowNode<'_> {
    type Target = FlowNodeFlags;

    #[inline]
    fn deref(&self) -> &FlowNodeFlags {
        self.links.header()
    }
}

trait FlowLayout<'db> {
    type Links: FlowLinks<'db>;
}

impl<'db> FlowLayout<'db> for u32 {
    type Links = DirectLinks<'db>;
}

impl<'db> FlowLayout<'db> for usize {
    type Links = PlainLinks<'db>;
}

type Links<'db> = <PKey as FlowLayout<'db>>::Links;

trait FlowLinks<'db>: Sized {
    fn new(flags: FlowFlags, antecedent: Option<P<'db, FlowNode<'db>>>) -> Self;
    fn header(&self) -> &FlowNodeFlags;
    fn antecedent(&self) -> Option<P<'db, FlowNode<'db>>>;
    fn antecedents(&self) -> Option<P<'db, FlowList<'db>>>;
    fn set_antecedents(&self, list: Option<P<'db, FlowList<'db>>>);
}

struct DirectLinks<'db> {
    header: FlowNodeFlags,
    antecedent: Option<P<'db, FlowNode<'db>>>,
    antecedents: OwnedCell<Option<P<'db, FlowList<'db>>>>,
}

impl<'db> FlowLinks<'db> for DirectLinks<'db> {
    #[inline]
    fn new(flags: FlowFlags, antecedent: Option<P<'db, FlowNode<'db>>>) -> Self {
        let header = FlowNodeFlags { flags: OwnedCell::new(flags) };
        Self { header, antecedent, antecedents: OwnedCell::new(None) }
    }

    #[inline]
    fn header(&self) -> &FlowNodeFlags {
        &self.header
    }

    #[inline]
    fn antecedent(&self) -> Option<P<'db, FlowNode<'db>>> {
        self.antecedent
    }

    #[inline]
    fn antecedents(&self) -> Option<P<'db, FlowList<'db>>> {
        self.antecedents.get()
    }

    #[inline]
    fn set_antecedents(&self, list: Option<P<'db, FlowList<'db>>>) {
        self.antecedents.set(list);
    }
}

// In the plain layout a label and a single predecessor share one word.
#[repr(u8)]
enum PlainLinks<'db> {
    Single(FlowNodeFlags, Option<P<'db, FlowNode<'db>>>),
    Label(FlowNodeFlags, OwnedCell<Option<P<'db, FlowList<'db>>>>),
}

impl<'db> FlowLinks<'db> for PlainLinks<'db> {
    #[inline]
    fn new(flags: FlowFlags, antecedent: Option<P<'db, FlowNode<'db>>>) -> Self {
        let header = FlowNodeFlags { flags: OwnedCell::new(flags) };
        if flags.intersects(FlowFlags::Label) {
            Self::Label(header, OwnedCell::new(None))
        } else {
            Self::Single(header, antecedent)
        }
    }

    #[inline]
    fn header(&self) -> &FlowNodeFlags {
        match self {
            Self::Single(header, _) | Self::Label(header, _) => header,
        }
    }

    #[inline]
    fn antecedent(&self) -> Option<P<'db, FlowNode<'db>>> {
        match self {
            Self::Single(_, link) => *link,
            Self::Label(..) => None,
        }
    }

    #[inline]
    fn antecedents(&self) -> Option<P<'db, FlowList<'db>>> {
        match self {
            Self::Single(..) => None,
            Self::Label(_, links) => links.get(),
        }
    }

    #[inline]
    fn set_antecedents(&self, list: Option<P<'db, FlowList<'db>>>) {
        let Self::Label(_, links) = self else {
            panic!("antecedents on a flow node that is not a label");
        };
        links.set(list);
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<FlowNode>() == if tsrs_core::COMPRESSED_PTRS { 16 } else { 24 });
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<FlowNode>() == 16);
};

impl<'db> FlowNode<'db> {
    pub fn new(
        flags: FlowFlags,
        node: Option<P<'db, Node<'db>>>,
        antecedent: Option<P<'db, FlowNode<'db>>>,
    ) -> FlowNode<'db> {
        assert!(
            antecedent.is_none() || !flags.intersects(FlowFlags::Label),
            "flow label created with an antecedent"
        );
        let links = Links::new(flags, antecedent);
        FlowNode { node: OwnedCell::new(node), links }
    }
    pub fn flags(&self) -> FlowFlags {
        self.flags.get()
    }
    pub fn node(&self) -> Option<P<'db, Node<'db>>> {
        self.node.get()
    }

    #[inline]
    pub fn antecedent(&self) -> Option<P<'db, FlowNode<'db>>> {
        self.links.antecedent()
    }

    #[inline]
    pub fn antecedents(&self) -> Option<P<'db, FlowList<'db>>> {
        self.links.antecedents()
    }

    /// Go `Antecedents = list`. Panics on a flow node that is not a label (Go gives antecedents only to labels).
    pub fn set_antecedents(&self, list: Option<P<'db, FlowList<'db>>>) {
        assert!(
            self.flags.get().intersects(FlowFlags::Label),
            "antecedents on a flow node that is not a label"
        );
        self.links.set_antecedents(list);
    }
}

pub struct FlowList<'db> {
    pub flow: P<'db, FlowNode<'db>>,
    pub next: OwnedCell<Option<P<'db, FlowList<'db>>>>,
}

pub type FlowLabel<'db> = FlowNode<'db>;

// FlowSwitchClauseData (synthetic AST node for FlowFlagsSwitchClause)

pub struct FlowSwitchClauseData<'db> {
    pub switch_statement: P<'db, Node<'db>>,
    pub clause_start: usize, // Start index of case/default clause range
    pub clause_end: usize,   // End index of case/default clause range
}

pub fn new_flow_switch_clause_data<'db>(
    db: crate::Db<'db>,
    switch_statement: P<'db, Node<'db>>,
    clause_start: usize,
    clause_end: usize,
) -> P<'db, Node<'db>> {
    new_node(db, Kind::Unknown, FlowSwitchClauseData { switch_statement, clause_start, clause_end })
}

impl FlowSwitchClauseData<'_> {
    pub fn is_empty(&self) -> bool {
        self.clause_start == self.clause_end
    }
}

// FlowReduceLabelData (synthetic AST node for FlowFlagsReduceLabel)

pub struct FlowReduceLabelData<'db> {
    pub target: P<'db, FlowLabel<'db>>,             // Target label
    pub antecedents: Option<P<'db, FlowList<'db>>>, // Temporary antecedent list
}

pub fn new_flow_reduce_label_data<'db>(
    db: crate::Db<'db>,
    target: P<'db, FlowLabel<'db>>,
    antecedents: Option<P<'db, FlowList<'db>>>,
) -> P<'db, Node<'db>> {
    new_node(db, Kind::Unknown, FlowReduceLabelData { target, antecedents })
}
