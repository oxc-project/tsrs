//! Non-function declarations of `inference.go`.

use crate::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct InferenceKey {
    pub(crate) source: TypeId,
    pub(crate) target: TypeId,
    pub(crate) priority: InferencePriority,
    pub(crate) contravariant: bool,
    pub(crate) bivariant: bool,
}

impl std::hash::Hash for InferenceKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Preserve every key field in two words, avoiding a separate hash mix for each small field (Go's `invokeOnce`
        // packs the same fields into a `CacheHashKey`).
        let types = u64::from(self.source.0) | (u64::from(self.target.0) << 32);
        let inference = u64::from(self.priority.memo_bits())
            | (u64::from(self.contravariant) << 32)
            | (u64::from(self.bivariant) << 33);
        state.write_u64(types);
        state.write_u64(inference);
    }
}

pub(crate) type InferenceStacks<'db, 'cx> =
    RecursionStacks<'db, 'cx, FxHashMap<InferenceKey, InferencePriority>>;

/// One inference walk borrows the caller's list. Only the empty scratch
/// collections are pooled, so no handle to the state can escape the walk.
#[derive(Default)]
pub struct InferenceState<'db, 'cx, 'a> {
    pub(crate) inferences: &'a [P<'cx, InferenceInfo<'db, 'cx>>],
    pub(crate) original_source: std::cell::Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) original_target: std::cell::Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) priority: std::cell::Cell<InferencePriority>,
    pub(crate) inference_priority: std::cell::Cell<InferencePriority>,
    pub(crate) contravariant: std::cell::Cell<bool>,
    pub(crate) bivariant: std::cell::Cell<bool>,
    pub(crate) propagation_type: std::cell::Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) stacks: std::cell::RefCell<InferenceStacks<'db, 'cx>>,
    /// The walk called `clear_cached_inferences` (the inference memo, infermemo.rs).
    pub(crate) cleared_inferences: std::cell::Cell<bool>,
    /// A walk's budget of `inferFromTypes` steps (deadreturn.rs), 0 for none, and the steps it has taken, counted only
    /// with a budget. Only the walk's own steps count, not those of other walks that run while it does (resolving a
    /// member's type for the first time, a nested `inferTypes`).
    pub(crate) step_budget: std::cell::Cell<u32>,
    pub(crate) steps: std::cell::Cell<u32>,
    /// The walk ran out of its budget.
    pub(crate) out_of_steps: std::cell::Cell<bool>,
}
