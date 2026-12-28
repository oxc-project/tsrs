#![forbid(unsafe_code)]

use bitflags::bitflags;
use tsrs_core::{OwnedCell, P, PKey};

use crate::ast::{Node, new_node};
use crate::kind::Kind;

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
pub struct FlowNode {
    pub node: OwnedCell<Option<P<Node>>>,
    links: Links,
}

pub struct FlowNodeFlags {
    pub flags: OwnedCell<FlowFlags>,
}

impl std::ops::Deref for FlowNode {
    type Target = FlowNodeFlags;

    #[inline]
    fn deref(&self) -> &FlowNodeFlags {
        self.links.header()
    }
}

trait FlowLayout {
    type Links: FlowLinks;
}

impl FlowLayout for u32 {
    type Links = DirectLinks;
}

impl FlowLayout for usize {
    type Links = PlainLinks;
}

type Links = <PKey as FlowLayout>::Links;

trait FlowLinks: Sized {
    fn new(flags: FlowFlags, antecedent: Option<P<FlowNode>>) -> Self;
    fn header(&self) -> &FlowNodeFlags;
    fn antecedent(&self) -> Option<P<FlowNode>>;
    fn antecedents(&self) -> Option<P<FlowList>>;
    fn set_antecedents(&self, list: Option<P<FlowList>>);
}

struct DirectLinks {
    header: FlowNodeFlags,
    antecedent: Option<P<FlowNode>>,
    antecedents: OwnedCell<Option<P<FlowList>>>,
}

impl FlowLinks for DirectLinks {
    #[inline]
    fn new(flags: FlowFlags, antecedent: Option<P<FlowNode>>) -> Self {
        let header = FlowNodeFlags { flags: OwnedCell::new(flags) };
        Self { header, antecedent, antecedents: OwnedCell::new(None) }
    }

    #[inline]
    fn header(&self) -> &FlowNodeFlags {
        &self.header
    }

    #[inline]
    fn antecedent(&self) -> Option<P<FlowNode>> {
        self.antecedent
    }

    #[inline]
    fn antecedents(&self) -> Option<P<FlowList>> {
        self.antecedents.get()
    }

    #[inline]
    fn set_antecedents(&self, list: Option<P<FlowList>>) {
        self.antecedents.set(list);
    }
}

// In the plain layout a label and a single predecessor share one word.
#[repr(u8)]
enum PlainLinks {
    Single(FlowNodeFlags, Option<P<FlowNode>>),
    Label(FlowNodeFlags, OwnedCell<Option<P<FlowList>>>),
}

impl FlowLinks for PlainLinks {
    #[inline]
    fn new(flags: FlowFlags, antecedent: Option<P<FlowNode>>) -> Self {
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
    fn antecedent(&self) -> Option<P<FlowNode>> {
        match self {
            Self::Single(_, link) => *link,
            Self::Label(..) => None,
        }
    }

    #[inline]
    fn antecedents(&self) -> Option<P<FlowList>> {
        match self {
            Self::Single(..) => None,
            Self::Label(_, links) => links.get(),
        }
    }

    #[inline]
    fn set_antecedents(&self, list: Option<P<FlowList>>) {
        let Self::Label(_, links) = self else {
            panic!("antecedents on a flow node that is not a label");
        };
        links.set(list);
    }
}

#[cfg(target_pointer_width = "64")]
const _: () =
    assert!(std::mem::size_of::<FlowNode>() == if tsrs_core::COMPRESSED_PTRS { 16 } else { 24 });
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<FlowNode>() == 16);

impl FlowNode {
    pub fn new(
        flags: FlowFlags,
        node: Option<P<Node>>,
        antecedent: Option<P<FlowNode>>,
    ) -> FlowNode {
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
    pub fn node(&self) -> Option<P<Node>> {
        self.node.get()
    }

    #[inline]
    pub fn antecedent(&self) -> Option<P<FlowNode>> {
        self.links.antecedent()
    }

    #[inline]
    pub fn antecedents(&self) -> Option<P<FlowList>> {
        self.links.antecedents()
    }

    /// Go `Antecedents = list`. Panics on a flow node that is not a label (Go gives antecedents only to labels).
    pub fn set_antecedents(&self, list: Option<P<FlowList>>) {
        assert!(
            self.flags.get().intersects(FlowFlags::Label),
            "antecedents on a flow node that is not a label"
        );
        self.links.set_antecedents(list);
    }
}

pub struct FlowList {
    pub flow: P<FlowNode>,
    pub next: OwnedCell<Option<P<FlowList>>>,
}

pub type FlowLabel = FlowNode;

// FlowSwitchClauseData (synthetic AST node for FlowFlagsSwitchClause)

pub struct FlowSwitchClauseData {
    pub switch_statement: P<Node>,
    pub clause_start: usize, // Start index of case/default clause range
    pub clause_end: usize,   // End index of case/default clause range
}

pub fn new_flow_switch_clause_data(
    switch_statement: P<Node>,
    clause_start: usize,
    clause_end: usize,
) -> P<Node> {
    new_node(Kind::Unknown, FlowSwitchClauseData { switch_statement, clause_start, clause_end })
}

impl FlowSwitchClauseData {
    pub fn is_empty(&self) -> bool {
        self.clause_start == self.clause_end
    }
}

// FlowReduceLabelData (synthetic AST node for FlowFlagsReduceLabel)

pub struct FlowReduceLabelData {
    pub target: P<FlowLabel>,             // Target label
    pub antecedents: Option<P<FlowList>>, // Temporary antecedent list
}

pub fn new_flow_reduce_label_data(
    target: P<FlowLabel>,
    antecedents: Option<P<FlowList>>,
) -> P<Node> {
    new_node(Kind::Unknown, FlowReduceLabelData { target, antecedents })
}
