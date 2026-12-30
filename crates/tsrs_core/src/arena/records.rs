//! Initialize a graph allocation and retain its original pointer for teardown.
//!
//! Only a completed write can register a destructor. The queue owns each
//! non-copyable entry until the storage is released or explicitly retained.

use super::{Allocation, Arena, Storage, p_layout};
use std::alloc::Layout;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::sync::atomic::AtomicPtr;

// An exclusive range derived from the owner, never from caller-supplied
// addresses. Recycled and newly allocated slots have MaybeUninit elements.
// Only a fresh, zero-filled Chunk can supply initialized bytes.
struct Writable<'a, T> {
    first: *mut T,
    len: usize,
    owner: PhantomData<&'a mut [T]>,
}

impl<'a, T> Writable<'a, T> {
    #[inline]
    #[expect(unsafe_code, reason = "borrow the aligned range held by its exclusive owner")]
    fn into_slice(self) -> &'a mut [T] {
        // SAFETY: the private constructors select aligned, writable slots
        // in one live allocation. They bind the unique borrow to the owner
        // and use MaybeUninit for every range that can have unwritten bytes.
        unsafe { std::slice::from_raw_parts_mut(self.first, self.len) }
    }
}

#[cfg(compressed_ptrs)]
impl crate::reserve::Chunk {
    /// A fresh chunk is entirely initialized. Arena backing storage
    /// has a separate type and cannot be observed through this method.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the returned slice must borrow the unique chunk owner exclusively"
    )]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        Writable { first: self.as_ptr(), len: self.size(), owner: PhantomData }.into_slice()
    }
}

#[cfg(all(compressed_ptrs, any(miri, not(target_os = "linux"))))]
impl crate::reserve::Backing {
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the clear requires exclusive access to the committed pages"
    )]
    pub(crate) fn clear_prefix(&mut self, len: usize) {
        assert!(len <= self.size());
        let bytes =
            Writable::<MaybeUninit<u8>> { first: self.as_ptr().cast(), len, owner: PhantomData };
        bytes.into_slice().fill(MaybeUninit::new(0));
    }
}

impl super::Disposal<'_> {
    pub(super) fn poison_released(&mut self) {
        // drop_records consumed every entry before releasing these ranges.
        // Keep all slabs mapped, even if poisoning unwinds. Other regions
        // may still own disjoint ranges in a shared slab.
        assert_eq!(self.pending.size_hint().1, Some(0));
        let retained = std::mem::ManuallyDrop::new(std::mem::take(&mut self.slabs));
        let ranges = self.arena.used_ranges();
        assert_eq!(ranges.len(), retained.len());
        for ((start, len), slab) in ranges.into_iter().zip(retained.iter()) {
            let base = slab.base();
            let offset = start.wrapping_sub(base.addr());
            assert!(offset <= slab.size && len <= slab.size - offset);
            let bytes = Writable::<MaybeUninit<u8>> {
                first: base.wrapping_add(offset).cast(),
                len,
                owner: PhantomData,
            };
            bytes.into_slice().fill(MaybeUninit::new(super::POISON));
        }
    }
}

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
    #[expect(unsafe_code, reason = "run the stored destructor for an initialized slot")]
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
        self.with_slots(count, |arena, first, slots| {
            let len = slots.len();
            let value = fill(slots);
            // Reborrowing slots for destruction can invalidate the pointer
            // on interior writes. Retain the allocation's original provenance.
            register(arena, Initialized { first, len });
            value
        })
    }

    // Reserve fresh storage without publishing any element or drop token.
    #[inline]
    fn with_slots<T: 'owner, R>(
        self,
        count: Option<usize>,
        use_slots: impl FnOnce(&Arena, *mut T, &'owner mut [MaybeUninit<T>]) -> R,
    ) -> R {
        self.access(|arena| {
            let (layout, len) = match count {
                None => (p_layout::<T>(), 1),
                Some(len) => (Layout::array::<T>(len).expect("arena slice layout"), len),
            };
            let first = arena.alloc_value::<T>(layout);
            // The layout covers len aligned elements. The writer holds
            // the entire allocation exclusively until publication.
            let slots = Writable { first: first.cast(), len, owner: PhantomData };
            use_slots(arena, first, slots.into_slice())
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

/// Unwritten slots of one record type in a worker's graph.
///
/// Moving the batch to another thread transfers the exclusive tail
/// without moving any published records or the allocator itself.
pub struct RecordBatch<'a, T> {
    // Passing a batch by value must not create a protected mutable
    // borrow of its slots. Keep the exclusive reference in a stable
    // cell, including when a batch moves between worker threads.
    spare: Box<std::cell::Cell<&'a mut [MaybeUninit<Slot<T>>]>>,
}

impl<T> Default for RecordBatch<'_, T> {
    fn default() -> Self {
        Self { spare: Box::default() }
    }
}

// A handle can name every slot, even with eight-byte compression.
#[repr(C, align(8))]
struct Slot<T>(T);

impl<'a, T: Send> RecordBatch<'a, T> {
    /// Call the typed writer only when refilling or registering a destructor.
    /// All writers supplied to a batch must borrow storage for the whole batch.
    #[inline]
    pub fn alloc(
        &self,
        value: T,
        writer: impl FnOnce() -> super::RecordWriter<'a, T>,
    ) -> crate::ArenaPtr<'a, T> {
        crate::ArenaPtr::from_allocation(self.write(value, writer))
    }

    #[inline]
    pub(crate) fn write(
        &self,
        value: T,
        writer: impl FnOnce() -> super::RecordWriter<'a, T>,
    ) -> Allocation<'a, T> {
        // Preserve destruction and the distinct addresses of zero-sized records.
        if std::mem::needs_drop::<T>() || size_of::<T>() == 0 || size_of::<T>() > 128 {
            return Storage::Private(writer().arena).write_record(value);
        }
        let mut slots = self.spare.take();
        if slots.is_empty() {
            slots = Storage::Private(writer().arena).with_slots(Some(32), |_, _, slots| slots);
        }
        let (slot, tail) = slots.split_first_mut().unwrap();
        self.spare.set(tail);
        Allocation(&slot.write(Slot(value)).0)
    }
}
