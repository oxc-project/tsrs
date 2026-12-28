//! One optional direct handle or a handle to an auxiliary record.

use super::P;
#[cfg(not(compressed_ptrs))]
use super::PointerStorage;

/// With plain pointers, shared storage tags the record pointer in its low
/// bit. Both referents must be aligned to at least two bytes.
pub enum PointerPair<A: 'static, B: 'static> {
    Direct(Option<P<A>>),
    Indirect(P<B>),
}

impl<A, B> Copy for PointerPair<A, B> {}

impl<A, B> Clone for PointerPair<A, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, B> Default for PointerPair<A, B> {
    fn default() -> Self {
        Self::Direct(None)
    }
}

#[cfg(not(compressed_ptrs))]
impl<A, B> PointerPair<A, B> {
    #[inline]
    fn pack(self) -> *mut () {
        const { assert!(std::mem::align_of::<A>() >= 2 && std::mem::align_of::<B>() >= 2) };
        match self {
            Self::Direct(None) => std::ptr::null_mut(),
            Self::Direct(Some(p)) => p.0.as_ptr().cast(),
            Self::Indirect(p) => p.0.as_ptr().cast::<()>().map_addr(|addr| addr | 1),
        }
    }

    // Only the private, invariant PointerStorage for this pair supplies a
    // pointer. Clear the tag without losing the original pointer's provenance.
    #[inline]
    fn unpack(ptr: *mut ()) -> Self {
        let Some(raw) = std::ptr::NonNull::new(ptr.map_addr(|addr| addr & !1)) else {
            return Self::Direct(None);
        };
        if ptr.addr() & 1 == 0 {
            Self::Direct(Some(super::ArenaPtr(raw.cast(), std::marker::PhantomData)))
        } else {
            Self::Indirect(super::ArenaPtr(raw.cast(), std::marker::PhantomData))
        }
    }
}

#[cfg(not(compressed_ptrs))]
shared_pointer!([<A, B>] PointerPair<A, B>, std::sync::atomic::AtomicPtr<()>,
    |pair| pair.pack(),
    |ptr| Self::unpack(ptr)
);

#[cfg(compressed_ptrs)]
impl<A, B> crate::frozen::SharedValue for PointerPair<A, B> {
    crate::shared_fallback!(@body);
}
