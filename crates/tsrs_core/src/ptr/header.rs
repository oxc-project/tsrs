//! Publish a parent pointer and the metadata of its child in one word.

#![forbid(unsafe_code)]

use super::ArenaPtr;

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

// The AST stores a four-byte parent and its fields directly in these modes.
#[cfg(any(compressed_ptrs, target_pointer_width = "32"))]
impl<T> crate::frozen::SharedValue for HeaderLink<'_, T> {
    crate::shared_fallback!(@body);
}
