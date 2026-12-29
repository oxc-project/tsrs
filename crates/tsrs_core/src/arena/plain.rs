//! Backing storage for arenas on targets without compressed handles.
//! A block has exactly the alignment of a chunk. The vector owns the
//! allocation and keeps its length at zero. The arena initializes records
//! in the spare capacity and runs their destructors before releasing it.

#![forbid(unsafe_code)]

use super::CHUNK_ALIGN;
use std::sync::atomic::{AtomicPtr, Ordering};

#[repr(align(16))]
struct Block {
    _bytes: [u8; CHUNK_ALIGN],
}

const _: () = {
    assert!(std::mem::size_of::<Block>() == CHUNK_ALIGN);
    assert!(std::mem::align_of::<Block>() == CHUNK_ALIGN);
};

pub(super) struct Chunk {
    _storage: Vec<Block>,
    base: AtomicPtr<u8>,
}

pub(super) fn alloc_chunk(size: usize, _huge: bool) -> Chunk {
    assert!(size != 0 && size.is_multiple_of(CHUNK_ALIGN));
    let mut storage = Vec::<Block>::with_capacity(size / CHUNK_ALIGN);
    // Obtain the writable pointer before sharing the owner. Nothing
    // resizes the vector or creates references to the block elements.
    let base = AtomicPtr::new(storage.as_mut_ptr().cast());
    Chunk { _storage: storage, base }
}

impl Chunk {
    pub(super) fn as_ptr(&self) -> *mut u8 {
        // The owner publishes its base once and never changes it.
        self.base.load(Ordering::Relaxed)
    }

    pub(super) fn into_permanent(self) -> *mut u8 {
        std::mem::ManuallyDrop::new(self).as_ptr()
    }
}
