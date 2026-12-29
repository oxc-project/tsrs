//! Fast provenance lookup for adjacent payloads in plain-pointer slabs.
//!
//! A live header holds a borrow of its slab. Cache pointers to fixed-size
//! ranges inside that slab, retaining the provenance of the allocation.
//! Small slabs and collisions can always use the ordered map.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicPtr, Ordering};

// No extra alignment requirement on the owner. Use a small table
// under Miri to exercise the fallback.
const SPAN: usize = 1 << 17;
const ADDRESS_BITS: u32 = if usize::BITS == 64 { 33 } else { 32 };
const COUNT: usize = if cfg!(miri) { 2 } else { 2 << (ADDRESS_BITS - SPAN.trailing_zeros()) };
static SLOTS: [AtomicPtr<u8>; COUNT] = [const { AtomicPtr::new(std::ptr::null_mut()) }; COUNT];
const PROBES: usize = 8;

#[inline]
fn index(addr: usize) -> usize {
    // A bucket can straddle two slabs. Leave room for both.
    (addr / SPAN * 2) & (COUNT - 1)
}

// Each intersecting bucket gets one full range inside the slab. Shift
// the ranges at the two ends inward. They may overlap but can never
// name bytes from another allocation, even in a shared bucket.
fn ranges(base: *mut u8, size: usize) -> impl Iterator<Item = (usize, *mut u8)> {
    let first = base.addr() / SPAN;
    let end = if size < SPAN { first } else { (base.addr() + (size - 1)) / SPAN + 1 };
    (first..end).map(move |bucket| {
        let address = (bucket * SPAN).clamp(base.addr(), base.addr() + (size - SPAN));
        (index(bucket * SPAN), base.with_addr(address))
    })
}

struct Origin {
    base: AtomicPtr<u8>,
    size: usize,
}

static SLABS: RwLock<BTreeMap<usize, Origin>> = RwLock::new(BTreeMap::new());

pub(super) fn register(base: *mut u8, size: usize) {
    let mut slabs = SLABS.write().unwrap();
    let old = slabs.insert(base.addr(), Origin { base: AtomicPtr::new(base), size });
    assert!(old.is_none());
    for (start, p) in ranges(base, size) {
        for i in 0..PROBES {
            let slot = &SLOTS[(start + i) & (COUNT - 1)];
            // Registration has exclusive access to all writers and completes
            // before any reference to the allocation is published.
            if slot.load(Ordering::Relaxed).is_null() {
                slot.store(p, Ordering::Relaxed);
                break;
            }
        }
    }
}

pub(super) fn remove(base: *mut u8) {
    let mut slabs = SLABS.write().unwrap();
    let old = slabs.remove(&base.addr()).expect("unregistered slab");
    for (start, p) in ranges(base, old.size) {
        let addr = p.addr();
        for i in 0..PROBES {
            let slot = &SLOTS[(start + i) & (COUNT - 1)];
            // Only the last owner removes an entry. The write lock orders
            // this clear before registration of any reused address.
            if slot.load(Ordering::Relaxed).addr() == addr {
                slot.store(std::ptr::null_mut(), Ordering::Relaxed);
                break;
            }
        }
    }
}

#[inline]
pub fn containing(addr: usize) -> *mut u8 {
    let start = index(addr);
    // A live record orders this access after the slab's registration.
    let p = SLOTS[start].load(Ordering::Relaxed);
    if !p.is_null() && addr.wrapping_sub(p.addr()) < SPAN {
        return p;
    }
    lookup(addr, start)
}

#[inline(never)]
fn lookup(addr: usize, start: usize) -> *mut u8 {
    for i in 1..PROBES {
        // A collision can force a miss but cannot change a live origin.
        let p = SLOTS[(start + i) & (COUNT - 1)].load(Ordering::Relaxed);
        if !p.is_null() && addr.wrapping_sub(p.addr()) < SPAN {
            return p;
        }
    }
    let slabs = SLABS.read().unwrap();
    let (&start, origin) = slabs.range(..=addr).next_back().expect("record outside an arena");
    assert!(addr - start < origin.size);
    // The lock publishes a pointer that is never modified.
    origin.base.load(Ordering::Relaxed)
}
