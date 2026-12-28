//! Recover the provenance of the allocation that contains a record.
//!
//! Plain pointers use separate slab allocations. A shared reference to
//! the header alone cannot be advanced to read the adjacent payload.
//! Keep the original pointer until the last chunk in the slab goes away.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicPtr, Ordering};

struct Origin {
    base: AtomicPtr<u8>,
    size: usize,
}

static SLABS: RwLock<BTreeMap<usize, Origin>> = RwLock::new(BTreeMap::new());

pub(super) fn register(base: *mut u8, size: usize) {
    let origin = Origin { base: AtomicPtr::new(base), size };
    let old = SLABS.write().unwrap().insert(base.addr(), origin);
    assert!(old.is_none());
}

pub(super) fn remove(base: *mut u8) {
    let old = SLABS.write().unwrap().remove(&base.addr());
    assert!(old.is_some());
}

pub fn containing(addr: usize) -> *mut u8 {
    let slabs = SLABS.read().unwrap();
    let (&start, origin) = slabs.range(..=addr).next_back().expect("record outside an arena");
    assert!(addr - start < origin.size);
    // The lock publishes a pointer that is never modified.
    origin.base.load(Ordering::Relaxed)
}
