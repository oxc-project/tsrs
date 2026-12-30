//! Non-function declarations of `flow.go`.

use std::sync::LazyLock;

use crate::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FlowType<'db, 'cx> {
    pub(crate) t: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) incomplete: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SharedFlow<'db, 'cx> {
    pub(crate) flow: P<'db, FlowNode<'db>>,
    pub(crate) flow_type: FlowType<'db, 'cx>,
    /// Flow memo (flowmemo.rs): the taint sources and flags of the frame that computed the value, and the height of
    /// the sub-walk it stands for.
    pub(crate) transient: u32,
    pub(crate) reference: u32,
    pub(crate) height: u16,
    pub(crate) flags: u8,
}

/// A walk owns one boxed state. Nested walks borrow it or take their own
/// state from the checker pool. Only idle states have a next link.
#[derive(Default)]
pub struct FlowState<'db, 'cx> {
    pub(crate) reference: std::cell::Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) declared_type: std::cell::Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) initial_type: std::cell::Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) flow_container: std::cell::Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) ref_key: std::cell::Cell<CacheHashKey>,
    pub(crate) depth: std::cell::Cell<u32>,
    pub(crate) shared_flow_start: std::cell::Cell<usize>,
    pub(crate) reduce_labels: std::cell::RefCell<Vec<P<'db, ast::Node<'db>>>>,
    pub(crate) next: Option<Box<FlowState<'db, 'cx>>>,
    // Flow memo (flowmemo.rs), per walk.
    /// The memo key; `memo_key_state` is 0 before it is computed, 1 if the reference has none, 2 if `memo_key` is it.
    pub(crate) memo_key: std::cell::Cell<u128>,
    pub(crate) memo_key_state: std::cell::Cell<u8>,
    /// Taint source of everything read from the reference node beyond its key.
    pub(crate) walk_floor: std::cell::Cell<u32>,
    /// Flow nodes and depths where the walk used a memo hit instead of walking a sub-graph.
    pub(crate) memo_used: std::cell::RefCell<Vec<(P<'db, FlowNode<'db>>, u32)>>,
    /// The walk reached the depth limit after using the memo and unwinds to walk again without it.
    pub(crate) memo_aborted: std::cell::Cell<bool>,
    /// The walk is that second walk: it fills the memo but does not consult it.
    pub(crate) memo_faithful: std::cell::Cell<bool>,
    /// `sharedFlows` entries of this walk whose value is transient.
    pub(crate) impure_shared: std::cell::Cell<u32>,
    /// `reduce_labels.len()`, kept as a number for the memo's per-frame test.
    pub(crate) reduce_depth: std::cell::Cell<u32>,
}

pub(crate) static TYPEOF_NE_FACTS: LazyLock<FxHashMap<&'static str, TypeFacts>> =
    LazyLock::new(|| {
        FxHashMap::from_iter([
            ("string", TypeFacts::TypeofNEString),
            ("number", TypeFacts::TypeofNENumber),
            ("bigint", TypeFacts::TypeofNEBigInt),
            ("boolean", TypeFacts::TypeofNEBoolean),
            ("symbol", TypeFacts::TypeofNESymbol),
            ("undefined", TypeFacts::NEUndefined),
            ("object", TypeFacts::TypeofNEObject),
            ("function", TypeFacts::TypeofNEFunction),
        ])
    });

pub(crate) const NON_DOTTED_NAME_CACHE_KEY: CacheHashKey = CacheHashKey::hash_string_128("?");

// A shared flow node has one cached bit. Keep it in the low bit of the
// identity key. The graph retains the node until every cache is gone.
#[derive(Default)]
pub(crate) struct Reachability<'db> {
    entries: hashbrown::HashTable<usize>,
    nodes: std::marker::PhantomData<P<'db, FlowNode<'db>>>,
}

impl<'db> Reachability<'db> {
    #[inline]
    fn hash(key: usize) -> u64 {
        use std::hash::BuildHasher;
        rustc_hash::FxBuildHasher.hash_one(key & !1)
    }
    #[inline]
    pub(crate) fn get(&self, node: P<'db, FlowNode<'db>>) -> Option<bool> {
        let key = node.addr();
        self.entries.find(Self::hash(key), |&v| v & !1 == key).map(|&v| v & 1 != 0)
    }
    #[inline]
    pub(crate) fn insert(&mut self, node: P<'db, FlowNode<'db>>, reachable: bool) {
        const {
            assert!(align_of::<FlowNode>() >= 2);
        }
        let key = node.addr();
        let value = key | usize::from(reachable);
        // A recursive walk can have inserted the key since the first probe.
        match self.entries.entry(Self::hash(key), |&v| v & !1 == key, |&v| Self::hash(v)) {
            hashbrown::hash_table::Entry::Occupied(mut slot) => *slot.get_mut() = value,
            hashbrown::hash_table::Entry::Vacant(slot) => {
                slot.insert(value);
            }
        }
    }
}
