//! Publish a parent pointer and the metadata of its child in one word.

#![forbid(unsafe_code)]

use super::ArenaPtr;
#[cfg(all(not(compressed_ptrs), target_pointer_width = "64"))]
use super::PointerStorage;

/// A parent and 19 bits of metadata. Plain 64-bit parents must be aligned
/// to eight bytes and have an address below 2^48.
pub struct HeaderLink<'owner, T> {
    parent: Option<ArenaPtr<'owner, T>>,
    metadata: u32,
}

impl<T> Copy for HeaderLink<'_, T> {}

impl<T> Clone for HeaderLink<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'owner, T> HeaderLink<'owner, T> {
    pub const METADATA_BITS: u32 = 19;

    #[inline]
    pub fn new(parent: Option<ArenaPtr<'owner, T>>, metadata: u32) -> Self {
        assert!(metadata < 1 << Self::METADATA_BITS);
        Self { parent, metadata }
    }

    #[inline]
    pub fn parent(self) -> Option<ArenaPtr<'owner, T>> {
        self.parent
    }

    #[inline]
    pub fn metadata(self) -> u32 {
        self.metadata
    }
}

#[cfg(all(not(compressed_ptrs), target_pointer_width = "64"))]
impl<T> HeaderLink<'_, T> {
    const PARENT_BITS: u32 = usize::BITS - Self::METADATA_BITS;

    #[inline]
    fn pack(self) -> *mut () {
        const { assert!(std::mem::align_of::<T>() >= 8) };
        let ptr = self.parent.map_or(std::ptr::null_mut(), |p| p.0.as_ptr().cast::<()>());
        assert_eq!(ptr.addr() >> 48, 0, "parent pointer exceeds 48 bits");
        ptr.map_addr(|addr| (addr >> 3) | ((self.metadata as usize) << Self::PARENT_BITS))
    }

    // Only the private PointerStorage of this exact type can supply the
    // packed pointer. Both address transformations preserve its provenance.
    #[inline]
    fn unpack(ptr: *mut ()) -> Self {
        let metadata = (ptr.addr() >> Self::PARENT_BITS) as u32;
        let target = ptr.map_addr(|addr| (addr & ((1 << Self::PARENT_BITS) - 1)) << 3);
        let parent = std::ptr::NonNull::new(target.cast::<T>())
            .map(|p| super::ArenaPtr(p, std::marker::PhantomData));
        Self { parent, metadata }
    }
}

#[cfg(all(not(compressed_ptrs), target_pointer_width = "64"))]
shared_pointer!([<'owner, T>] HeaderLink<'owner, T>, std::sync::atomic::AtomicPtr<()>,
    |link| link.pack(), |ptr| Self::unpack(ptr)
);

// The AST stores a four-byte parent and its fields directly in these modes.
#[cfg(any(compressed_ptrs, target_pointer_width = "32"))]
impl<T> crate::frozen::SharedValue for HeaderLink<'_, T> {
    crate::shared_fallback!(@body);
}
