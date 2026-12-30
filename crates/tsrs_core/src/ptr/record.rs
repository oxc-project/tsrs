//! Allocate typed headers and their payloads without relying on a byte offset.

use crate::arena::{RecordArena, RecordWriter};

/// A header with an owned payload. Unlike `Joined`, both fields are
/// initialized together before the record is moved into its arena.
#[repr(C)]
pub struct Attached<H, D> {
    pub header: H,
    pub data: D,
}

impl<'a, H, D> crate::ArenaPtr<'a, Attached<H, D>> {
    /// The header is the first field and always retains its arena identity.
    #[inline]
    pub fn header(self) -> crate::ArenaPtr<'a, H> {
        const {
            assert!(size_of::<H>() != 0);
        }
        crate::ArenaPtr::from_aligned(&self.into_ref().header)
    }
}

/// A header built with a direct borrow of the adjacent payload.
///
/// Install the header only after moving the payload into place. The
/// disjoint fields can then be shared for the lifetime of the allocation.
/// If construction unwinds, the owner still drops the payload.
#[repr(C)]
pub struct Joined<H, D> {
    header: Option<H>,
    data: D,
}

impl<H, D> Joined<H, D> {
    pub const HEADER_OFFSET: usize = std::mem::offset_of!(Self, header);
    pub const PAYLOAD_OFFSET: usize = std::mem::offset_of!(Self, data);
}

impl<H: Send, D: Send> Joined<H, D> {
    #[inline]
    pub fn allocate_with_handle<'a>(
        writer: &RecordWriter<'a, Self>,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (crate::ArenaPtr<'a, H>, crate::ArenaPtr<'a, D>)
    where
        Self: 'a,
    {
        const {
            assert!(std::mem::offset_of!(Self, data).is_multiple_of(8));
            assert!(std::mem::size_of::<D>() != 0);
        }
        let (header, payload) = Self::allocate(writer, data, header);
        (header, crate::ArenaPtr::from_aligned(payload))
    }

    #[inline]
    fn build<'a>(&'a mut self, header: impl FnOnce(&'a D) -> H) -> (crate::ArenaPtr<'a, H>, &'a D) {
        const {
            assert!(size_of::<H>() != 0);
        }
        (crate::ArenaPtr::from_aligned(self.header.insert(header(&self.data))), &self.data)
    }
    #[inline]
    pub fn allocate_local<'a>(
        local: &'a RecordArena,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (crate::ArenaPtr<'a, H>, &'a D)
    where
        Self: 'a,
    {
        local.initialize_dropless(Self { header: None, data }, |slot| slot.build(header))
    }
    #[inline]
    pub fn allocate<'a>(
        writer: &RecordWriter<'a, Self>,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (crate::ArenaPtr<'a, H>, &'a D)
    where
        Self: 'a,
    {
        writer.initialize(Self { header: None, data }, |slot| slot.build(header))
    }
    #[inline]
    pub fn allocate_batch<'a>(
        batch: &crate::arena::RecordBatch<'a, Self>,
        writer: impl FnOnce() -> RecordWriter<'a, Self>,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (crate::ArenaPtr<'a, H>, &'a D)
    where
        Self: 'a,
    {
        batch.initialize(Self { header: None, data }, writer, |slot| slot.build(header))
    }
}
