//! One optional direct handle or a handle to an auxiliary record.

use super::ArenaPtr;

/// Shared storage tags the low bit of the record pointer. Both targets
/// must be aligned to at least two bytes.
pub enum PointerPair<'owner, A, B> {
    Direct(Option<ArenaPtr<'owner, A>>),
    Indirect(ArenaPtr<'owner, B>),
}

impl<A, B> Copy for PointerPair<'_, A, B> {}

impl<A, B> Clone for PointerPair<'_, A, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, B> Default for PointerPair<'_, A, B> {
    fn default() -> Self {
        Self::Direct(None)
    }
}
