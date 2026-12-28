//! One optional direct handle or a handle to an auxiliary record.

use super::ArenaPtr;

/// With plain pointers, shared storage tags the record pointer in its low
/// bit. Both referents must be aligned to at least two bytes.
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

#[cfg(compressed_ptrs)]
impl<A, B> crate::frozen::SharedValue for PointerPair<'_, A, B> {
    crate::shared_fallback!(@body);
}
