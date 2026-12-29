//! Initialize a graph allocation and retain its original pointer for teardown.
//!
//! Only a completed write can register a destructor. The queue owns each
//! non-copyable entry until the storage is released or explicitly retained.

use super::{Allocation, Arena, Storage, p_layout};
use std::alloc::Layout;
use std::mem::MaybeUninit;
use std::sync::atomic::AtomicPtr;

/// The only way to create an entry is to consume an initialized allocation.
/// The function consumes the entire entry, including its pointer.
pub(super) struct Entry {
    pointer: AtomicPtr<u8>,
    destroy: fn(Entry),
}

impl Entry {
    #[inline]
    pub(super) fn dispose(self) {
        (self.destroy)(self);
    }
}

#[derive(Default)]
pub(super) struct DropList {
    values: Vec<Entry>,
    // Multi-element batches follow all individual values, including
    // single-element batches. Within each queue preserve allocation order.
    batches: Vec<Entry>,
}

impl DropList {
    pub(super) fn entries(&self) -> usize {
        self.values.len() + self.batches.len()
    }

    pub(super) fn heap_bytes(&self) -> usize {
        (self.values.capacity() + self.batches.capacity()) * size_of::<Entry>()
    }

    pub(super) fn pending(self) -> Pending {
        self.values.into_iter().chain(self.batches)
    }
}

pub(super) type Pending = std::iter::Chain<std::vec::IntoIter<Entry>, std::vec::IntoIter<Entry>>;

/// Own the right to register the freshly initialized slots for destruction.
/// Their shared borrows can then be published without exposing a raw pointer.
struct Initialized<T> {
    first: *mut T,
    len: usize,
}

impl<T: Send> Initialized<T> {
    #[inline]
    fn register(self, arena: &Arena, batch: bool) {
        if !std::mem::needs_drop::<T>() || !arena.track_drops {
            return;
        }
        let mut drops = arena.drops.borrow_mut();
        let entries = if batch { &mut drops.batches } else { &mut drops.values };
        for i in 0..self.len {
            entries.push(Entry {
                pointer: AtomicPtr::new(self.first.wrapping_add(i).cast()),
                destroy: |entry| {
                    // SAFETY: each entry owns one initialized T until disposal.
                    // Only this constructor pairs the pointer with its callback.
                    // The queue consumes each entry after all borrows end and
                    // before releasing the slabs, even when a destructor panics.
                    unsafe { entry.pointer.into_inner().cast::<T>().drop_in_place() };
                },
            });
        }
    }
}

impl<'owner> Storage<'owner> {
    // A handle needs pointer alignment and a distinct address even for a
    // zero-sized value. Slice elements use their ordinary array layout.
    // Keep the fill operation private. Every caller initializes all slots
    // before returning, or unwinds without registering any of them.
    #[inline]
    fn initialize<T: 'owner, R>(
        self,
        count: Option<usize>,
        fill: impl FnOnce(&'owner mut [MaybeUninit<T>]) -> R,
        register: impl FnOnce(&Arena, Initialized<T>),
    ) -> R {
        self.access(|arena| {
            let (layout, len) = match count {
                None => (p_layout::<T>(), 1),
                Some(len) => (Layout::array::<T>(len).expect("arena slice layout"), len),
            };
            let first = arena.alloc_value::<T>(layout);
            // SAFETY: the selected layout covers len aligned elements of T
            // in a fresh allocation. Only this writer has access until it
            // finishes. The owner keeps the storage live after publication.
            let slots = unsafe { std::slice::from_raw_parts_mut(first.cast(), len) };
            let value = fill(slots);
            // Reborrowing slots for destruction can invalidate the pointer
            // on interior writes. Retain the allocation's original provenance.
            register(arena, Initialized { first, len });
            value
        })
    }

    /// Only a typed owner can register a non-static destructor. Shared
    /// region and thread allocation interfaces require static T.
    #[inline]
    pub(super) fn write_record<T: Send>(self, value: T) -> Allocation<'owner, T> {
        self.initialize(
            None,
            |slots| Allocation(slots[0].write(value)),
            |arena, item| item.register(arena, false),
        )
    }

    #[inline]
    pub(super) fn allocate_dropless<T>(self, value: T) -> Allocation<'owner, T> {
        const { assert!(!std::mem::needs_drop::<T>(), "this record needs a typed owner") };
        self.initialize(None, |slots| Allocation(slots[0].write(value)), |_, _| {})
    }

    #[inline]
    pub(super) fn alloc_slice_copy<T: Copy>(self, src: &[T]) -> &'owner [T] {
        self.initialize(Some(src.len()), |slots| slots.write_copy_of_slice(src), |_, _| {})
    }

    #[inline]
    pub(super) fn write_records<T: Send>(self, items: Vec<T>) -> &'owner [T] {
        let batch = items.len() > 1;
        let boxed = items.into_boxed_slice();
        self.initialize(
            None,
            |slots| Allocation(slots[0].write(boxed)),
            |arena, item| item.register(arena, batch),
        )
        .get()
    }

    #[inline]
    pub(super) fn clone_records<T: Clone + Send>(self, items: &[T]) -> &'owner [T] {
        self.initialize(
            Some(items.len()),
            |slots| slots.write_clone_of_slice(items),
            |arena, slots| slots.register(arena, items.len() > 1),
        )
    }
}
