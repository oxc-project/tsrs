//! The audit and shared checker each publish only their own allocations.
//! Registries hold numeric bounds, never a reference into another worker's arena.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, Weak};

struct Span {
    start: usize,
    end: usize,
    owner: Weak<Owner>,
}

pub struct Owner(&'static Registry);

impl Drop for Owner {
    fn drop(&mut self) {
        let mut ranges = self.0.ranges.write().unwrap();
        ranges.retain(|_, span| !std::ptr::eq(span.owner.as_ptr(), self));
        // Release the update before readers use the empty-map fast path.
        self.0.present.store(!ranges.is_empty(), Ordering::Release);
    }
}

pub struct Registry {
    ranges: RwLock<BTreeMap<usize, Span>>,
    present: AtomicBool,
}

impl Registry {
    pub const fn new() -> Self {
        Self { ranges: RwLock::new(BTreeMap::new()), present: AtomicBool::new(false) }
    }

    pub fn owner(&'static self) -> Arc<Owner> {
        Arc::new(Owner(self))
    }

    pub fn publish(&self, pending: Pending) {
        if pending.0.is_empty() {
            return;
        }
        let mut frozen = self.ranges.write().unwrap();
        for span in pending.0 {
            if span.owner.strong_count() == 0 {
                continue;
            }
            if let Some((_, prior)) = frozen.range_mut(..span.start).next_back()
                && prior.end == span.start
                && prior.owner.ptr_eq(&span.owner)
            {
                prior.end = span.end;
            } else {
                frozen.insert(span.start, span);
            }
        }
        // Release the updated ranges before the fast check in active().
        self.present.store(!frozen.is_empty(), Ordering::Release);
    }

    #[inline]
    pub fn active(&self) -> bool {
        // Acquire the publication of the first frozen range.
        self.present.load(Ordering::Acquire)
    }

    #[inline]
    pub fn contains(&self, addr: usize) -> bool {
        self.active()
            && self
                .ranges
                .read()
                .unwrap()
                .range(..=addr)
                .next_back()
                .is_some_and(|(_, span)| addr < span.end && span.owner.strong_count() > 0)
    }
}

#[derive(Default)]
pub struct Pending(Vec<Span>);

impl Pending {
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    pub fn observe(&mut self, owner: &Arc<Owner>, start: usize, end: usize) {
        if start == end {
            return;
        }
        if let Some(previous) = self.0.last_mut()
            && previous.end == start
            && previous.owner.as_ptr() == Arc::as_ptr(owner)
        {
            previous.end = end;
        } else {
            self.0.push(Span { start, end, owner: Arc::downgrade(owner) });
        }
    }
}
