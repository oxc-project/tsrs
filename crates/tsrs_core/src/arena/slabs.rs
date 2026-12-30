//! Region slabs. Each lease reserves an interval in a worker's bump.
//! Moving a region transfers ownership of its slabs, never their cursors.

#![forbid(unsafe_code)]

use super::{PAGE, SlabMode};
use static_alloc::unsync::BumpSlice;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const SLAB_SIZE: usize = 1 << 20;
const LARGE_SLAB_SIZE: usize = 16 << 20;

pub(super) type Blocks = elsa::FrozenVec<Box<BumpSlice>>;

#[inline]
pub(super) fn position(block: &BumpSlice) -> usize {
    block.data_ptr().as_ptr().addr() + block.level().byte_offset()
}

pub(super) struct Slab {
    block: thread_local::ThreadLocal<Box<BumpSlice>>,
    retired: AtomicBool,
}

impl Slab {
    fn new(size: usize) -> Self {
        let block = thread_local::ThreadLocal::new();
        block.get_or(|| BumpSlice::new(size));
        Self { block, retired: AtomicBool::new(false) }
    }
    fn local(&self) -> &BumpSlice {
        self.block.get().unwrap()
    }
    fn available(&self) -> bool {
        // Retirement prevents another worker from scheduling new leases.
        !self.retired.load(Ordering::Acquire)
    }
    fn reset(&mut self) {
        for block in &mut self.block {
            block.reset();
        }
    }
}

struct Current {
    slab: Arc<Slab>,
    end: usize,
}

impl Current {
    fn new(size: usize) -> Self {
        let slab = Arc::new(Slab::new(size));
        let end = position(slab.local());
        Self { slab, end }
    }
    fn reserve(&mut self, size: usize, limit: usize) {
        if !self.slab.available() {
            *self = Self::new(limit);
        } else if let Some(slab) = Arc::get_mut(&mut self.slab) {
            slab.reset();
            self.end = position(slab.local());
        } else if self.end + size > self.slab.local().data_ptr().as_ptr().addr() + limit {
            *self = Self::new(limit);
        }
        // Seal an earlier reservation before lending the tail to a sibling.
        // If that region is used again, its saved position no longer matches
        // and it starts a fresh chunk. Live values are never moved.
        advance(self.slab.local(), self.end);
        self.end += size;
    }
}

fn advance(block: &BumpSlice, end: usize) {
    let padding = end - position(block);
    if padding > 0 {
        let _ = block.bump_array::<u8>(padding).unwrap();
    }
}

thread_local! {
    static SMALL: Cell<Option<Current>> = const { Cell::new(None) };
    static LARGE: Cell<Option<Current>> = const { Cell::new(None) };
}

fn slot(large: bool) -> &'static std::thread::LocalKey<Cell<Option<Current>>> {
    if large { &LARGE } else { &SMALL }
}

pub(super) enum Lease {
    Shared { slab: Arc<Slab>, thread: std::thread::ThreadId, large: bool },
    // A dedicated block also works after thread-local destruction has begun.
    // Each block lends its cursor at most once.
    Dedicated(parking_lot::Mutex<Box<BumpSlice>>),
}

impl Lease {
    pub(super) fn new(size: usize, mode: SlabMode) -> Self {
        let large = mode == SlabMode::Large;
        let limit = if large { LARGE_SLAB_SIZE } else { SLAB_SIZE };
        if mode != SlabMode::Independent
            && size <= limit / 4
            && let Ok(lease) = slot(large).try_with(|cache| {
                let mut current = cache.take().unwrap_or_else(|| Current::new(limit));
                current.reserve(size, limit);
                let lease = Self::Shared {
                    slab: Arc::clone(&current.slab),
                    thread: std::thread::current().id(),
                    large,
                };
                cache.set(Some(current));
                lease
            })
        {
            return lease;
        }
        let size = size.checked_next_multiple_of(PAGE).expect("arena slab size overflow");
        if slot(large).try_with(|_| ()).is_ok() {
            return Self::Shared {
                slab: Arc::new(Slab::new(size)),
                thread: std::thread::current().id(),
                large,
            };
        }
        Self::Dedicated(parking_lot::Mutex::new(BumpSlice::new(size)))
    }

    pub(super) fn block(&self) -> Option<&BumpSlice> {
        match self {
            Self::Shared { slab, thread, .. } => {
                (std::thread::current().id() == *thread).then(|| slab.local())
            }
            Self::Dedicated(lock) => Some(parking_lot::MutexGuard::leak(lock.try_lock()?)),
        }
    }

    pub(super) fn trim(&self, new_end: usize, end: usize) -> bool {
        let Self::Shared { slab, large, .. } = self else { return false };
        let Some(block) = self.block() else { return false };
        slot(*large)
            .try_with(|cache| {
                let Some(mut current) = cache.take() else { return false };
                let last = Arc::ptr_eq(&current.slab, slab) && current.end == end;
                if last {
                    advance(block, new_end);
                    current.end = new_end;
                }
                cache.set(Some(current));
                last
            })
            .unwrap_or(false)
    }
}

#[derive(Default)]
pub(super) struct Pool {
    pub(super) leases: elsa::sync::FrozenVec<Box<Lease>>,
    pub(super) owned: super::records::OwnedValues,
}

impl Pool {
    pub(super) fn dispose(&mut self, retire: bool) {
        if retire {
            static RETIRED: std::sync::Mutex<Vec<Lease>> = std::sync::Mutex::new(Vec::new());
            let mut retired = RETIRED.lock().unwrap();
            for lease in std::mem::take(&mut self.leases).into_vec() {
                if let Lease::Shared { slab, .. } = lease.as_ref() {
                    // Release publishes retirement before a later lease checks the slab.
                    slab.retired.store(true, Ordering::Release);
                }
                retired.push(*lease);
            }
        }
        self.owned.dispose(retire);
    }
}
