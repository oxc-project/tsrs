//! Rust-owned records. Dropless values use uninitialized typed slots in a
//! bump allocator. Records with drop glue stay in their original boxes.
//!
//! Every returned reference borrows the actual owner. No reference is
//! reconstructed from the address used for accounting.

#![forbid(unsafe_code)]

use super::{Allocation, RecordWriter, Storage};
use parking_lot::{Mutex, MutexGuard};
use static_alloc::leaked::LeakBox;
use std::any::Any;
use std::mem::{MaybeUninit, needs_drop, size_of};

/// A tree of these owns every concrete type written to a graph. Keeping
/// the elements typed lets Rust check borrows used by their destructors.
pub struct Records<T> {
    entries: std::sync::OnceLock<Box<Entries<T>>>,
}

impl<T> Default for Records<T> {
    fn default() -> Self {
        Self { entries: std::sync::OnceLock::new() }
    }
}

// Drop all scalars and single-element arrays before the larger batches.
// Vec and Box drop glue continue at the next element if a destructor panics.
struct Entries<T> {
    values: List<T>,
    batches: List<T>,
}

type List<T> = elsa::sync::FrozenVec<Box<Mutex<Entry<T>>>>;

enum Entry<T> {
    Value(T),
    Slice(Box<[T]>),
}

impl<T> Records<T> {
    fn insert_with<'a, R>(
        &'a self,
        value: Entry<T>,
        batch: bool,
        init: impl FnOnce(&'a mut [T]) -> R,
    ) -> R {
        let entries = self
            .entries
            .get_or_init(|| Box::new(Entries { values: List::new(), batches: List::new() }));
        let entries = if batch { &entries.batches } else { &entries.values };
        // Only the inserting worker can access this lock. Consuming its
        // unique guard borrows the value for the life of the list, even
        // for Send-only elements. The list still owns and drops the box.
        let entry = entries.push_get(Box::new(Mutex::new(value)));
        init(match MutexGuard::leak(entry.lock()) {
            Entry::Value(value) => std::slice::from_mut(value),
            Entry::Slice(values) => values,
        })
    }
}

impl<'a, T: Send> RecordWriter<'a, T> {
    #[inline]
    pub(super) fn write(&self, value: T) -> Allocation<'a, T> {
        self.initialize(value, |slot| Allocation(slot))
    }

    /// Complete a record at its final address before exposing any shared view.
    #[inline]
    pub(crate) fn initialize<R>(&self, value: T, init: impl FnOnce(&'a mut T) -> R) -> R {
        if !needs_drop::<T>() || !self.arena.track_drops {
            return Storage::Private(self.arena).initialize(value, init);
        }
        self.records.insert_with(Entry::Value(value), false, |values| {
            self.arena.track(values, 1);
            init(&mut values[0])
        })
    }

    #[inline]
    pub(super) fn clone_slice(&self, items: &[T]) -> &'a [T]
    where
        T: Clone,
    {
        if !needs_drop::<T>() || !self.arena.track_drops {
            return Storage::Private(self.arena).slots(items.len()).write_clone_of_slice(items);
        }
        // Clone before appending. The temporary Vec drops the initialized
        // prefix on unwind and a reentrant clone can use the same writer.
        let values = self.batch(items.to_vec());
        self.arena.track(values, values.len());
        values
    }

    #[inline]
    pub(super) fn batch(&self, items: Vec<T>) -> &'a [T] {
        if items.is_empty() {
            return &[];
        }
        let batch = items.len() > 1;
        self.records.insert_with(Entry::Slice(items.into_boxed_slice()), batch, |values| &*values)
    }
}

type GraphSlot<'db, T> = crate::sharedgraph::OvCell<Option<crate::ArenaPtr<'db, T>>>;

impl<'a, 'db: 'a, T: Sync + 'db> RecordWriter<'a, GraphSlot<'db, T>> {
    /// Create unfilled graph links at their final overlay addresses.
    /// This constructor only writes empty pointers. It cannot invoke an
    /// application callback or reenter the allocator while a chunk grows.
    #[inline]
    pub fn alloc_empty_slots(&self, n: usize) -> &'a [GraphSlot<'db, T>] {
        if n == 0 {
            return &[];
        }
        if needs_drop::<GraphSlot<'db, T>>() && self.arena.track_drops {
            let values = self.batch(std::iter::repeat_with(GraphSlot::default).take(n).collect());
            self.arena.track(values, n);
            return values;
        }
        let layout = std::alloc::Layout::array::<GraphSlot<'db, T>>(n)
            .expect("arena allocation size overflow");
        self.arena
            .private_alloc(layout, |b| b.try_alloc_slice_fill_with(n, |_| GraphSlot::default()))
    }
    /// Copy the present links in order into a permanent graph slice.
    /// Most lists have no holes. A missing property can leave an empty
    /// slot, in which case we expose only the populated prefix.
    #[inline]
    pub fn collect_links(&self, slots: &[GraphSlot<'db, T>]) -> &'a [crate::ArenaPtr<'db, T>] {
        let mut present = slots.iter().filter_map(crate::sharedgraph::OvCell::get);
        let Some(first) = present.next() else { return &[] };
        let n = slots.len();
        let layout = std::alloc::Layout::array::<crate::ArenaPtr<'db, T>>(n)
            .expect("arena allocation size overflow");
        let len = std::cell::Cell::new(n);
        let items = self.arena.private_alloc(layout, |b| {
            let mut links = std::iter::once(first).chain(present.clone());
            b.try_alloc_slice_fill_with(n, |i| {
                links.next().unwrap_or_else(|| {
                    len.set(len.get().min(i));
                    first
                })
            })
        });
        &items[..len.get()]
    }
}

// Regions and owned graph data accept arbitrary Send + 'static values.
// Downcasting is confined to insertion, while the concrete type is known.
trait Stored: Send {
    fn value(&mut self) -> &mut dyn Any;
    fn clear(&mut self);
}
struct Owned<T>(Option<T>);
impl<T: Send + 'static> Stored for Owned<T> {
    fn value(&mut self) -> &mut dyn Any {
        self.0.as_mut().unwrap()
    }
    fn clear(&mut self) {
        self.0 = None;
    }
}
type OwnedBox = Box<Mutex<dyn Stored>>;

#[derive(Default)]
pub(super) struct OwnedValues {
    list: elsa::sync::FrozenVec<OwnedBox>,
    permanent: std::sync::atomic::AtomicUsize,
}

impl OwnedValues {
    fn insert<T: Send + 'static>(&self, value: T) -> &T {
        // Exactly one worker borrows each element. Like the typed list,
        // a locked box can still be destroyed by its exclusive owner.
        let entry = self.list.push_get(Box::new(Mutex::new(Owned(Some(value)))));
        MutexGuard::leak(entry.lock()).value().downcast_mut::<T>().unwrap()
    }
    pub(super) fn retain_prefix(&self) {
        // The region's owner lock serializes changes to this prefix.
        self.permanent.store(self.list.len(), std::sync::atomic::Ordering::Relaxed);
    }
    pub(super) fn dispose(&mut self, retire: bool) {
        static KEPT: std::sync::Mutex<Vec<OwnedBox>> = std::sync::Mutex::new(Vec::new());
        let mut list = std::mem::take(&mut self.list).into_vec();
        let count = *self.permanent.get_mut();
        if count == 0 && !retire {
            return;
        }
        // Permanent values must remain live. Retirement drops the other
        // objects in place and retains only their address storage.
        if retire {
            for entry in &mut list[count..] {
                entry.get_mut().clear();
            }
        } else {
            list.truncate(count);
        }
        KEPT.lock().unwrap().append(&mut list);
    }
}

impl<'owner> Storage<'owner> {
    #[inline]
    fn slots<T>(self, n: usize) -> &'owner mut [MaybeUninit<T>] {
        let layout = std::alloc::Layout::array::<T>(n).expect("arena allocation size overflow");
        if n == 0 {
            return &mut [];
        }
        let shared = match self {
            Self::Private(local) => {
                return local.private_alloc(layout, |b| {
                    b.try_alloc_slice_fill_with(n, |_| MaybeUninit::<T>::uninit())
                });
            }
            Self::Shared(shared) => shared,
        };
        if size_of::<T>() == 0 {
            // A zero-sized slice has alignment and a length, but no allocation to reclaim.
            // A Vec of zero-sized values has usize::MAX capacity and owns
            // no heap allocation. Its descriptor stays with the worker.
            let slot = shared.with_bump(std::alloc::Layout::new::<Vec<T>>(), |block| {
                block.bump_box::<Vec<T>>().ok().map(LeakBox::leak)
            });
            return &mut slot.write(Vec::new()).spare_capacity_mut()[..n];
        }
        shared.with_bump(layout, |block| block.bump_array::<T>(n).ok().map(LeakBox::leak))
    }

    #[inline]
    fn write<T>(self, value: T) -> Allocation<'owner, T> {
        self.initialize(value, |slot| Allocation(slot))
    }

    #[inline]
    fn initialize<T: 'owner, R>(self, value: T, init: impl FnOnce(&'owner mut T) -> R) -> R {
        // Reserve a byte for identity even for a zero-sized, aligned type.
        if size_of::<T>() == 0 {
            #[repr(C)]
            struct Identity<T>(T, u8);
            let slot = self.slots(1)[0].write(Identity(value, 0));
            init(&mut slot.0)
        } else if let Self::Private(local) = self {
            let slot = local.private_alloc(std::alloc::Layout::new::<T>(), |b| {
                b.try_alloc(MaybeUninit::uninit())
            });
            init(slot.write(value))
        } else {
            init(self.slots(1)[0].write(value))
        }
    }

    #[inline]
    pub(super) fn initialize_dropless<T: 'owner, R>(
        self,
        value: T,
        init: impl FnOnce(&'owner mut T) -> R,
    ) -> R {
        const {
            assert!(!needs_drop::<T>());
        }
        self.initialize(value, init)
    }

    #[inline]
    pub(super) fn allocate_dropless<T>(self, value: T) -> Allocation<'owner, T> {
        const {
            assert!(!needs_drop::<T>());
        }
        self.write(value)
    }

    #[inline]
    pub(super) fn alloc_slice_copy<T: Copy>(self, src: &[T]) -> &'owner [T] {
        self.slots(src.len()).write_copy_of_slice(src)
    }

    #[inline]
    pub(super) fn allocate<T: Send + 'static>(self, value: T) -> Allocation<'owner, T> {
        if !needs_drop::<T>() {
            return self.write(value);
        }
        if !self.access(|arena| arena.track_drops) {
            return self.write(value);
        }
        self.access(|arena| {
            let values = match self {
                Self::Private(arena) => &arena.owned,
                Self::Shared(shared) => &shared.1.owned,
            };
            let result = values.insert(value);
            arena.track(std::slice::from_ref(result), 1);
            Allocation(result)
        })
    }

    #[inline]
    pub(super) fn alloc_vec<T: Send + 'static>(self, items: Vec<T>) -> &'owner [T] {
        if items.is_empty() {
            return &[];
        }
        self.allocate(items.into_boxed_slice()).get()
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

// Every batch entry can be the start of an aligned record header.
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
        self.initialize(value, writer, |slot| Allocation(slot))
    }

    #[inline]
    pub(crate) fn initialize<R>(
        &self,
        value: T,
        writer: impl FnOnce() -> super::RecordWriter<'a, T>,
        init: impl FnOnce(&'a mut T) -> R,
    ) -> R {
        // Preserve destruction and the distinct addresses of zero-sized records.
        if std::mem::needs_drop::<T>() || size_of::<T>() == 0 || size_of::<T>() > 128 {
            return writer().initialize(value, init);
        }
        let mut slots = self.spare.take();
        if slots.is_empty() {
            slots = Storage::Private(writer().arena).slots(32);
        }
        let (slot, tail) = slots.split_first_mut().unwrap();
        self.spare.set(tail);
        init(&mut slot.write(Slot(value)).0)
    }
}
