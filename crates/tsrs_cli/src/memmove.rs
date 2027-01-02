// The `memmove` of the aarch64 musl binary (src/main.rs exports it). musl's own copies a byte at a time unless both
// pointers have the same alignment modulo 8, and inserting into a sorted list of 4-byte handles never does
// (notes/perf-musl-pgo-bolt.md). Its x86-64 one is assembly and fast.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{Ordering, compiler_fence};

/// C `memmove`. Every target compiles it, for its test.
///
/// # Safety
///
/// `src` must be valid for reading `n` bytes and `dest` for writing them.
pub unsafe fn memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (to, from) = (dest.cast::<u8>(), src.cast::<u8>());
    let ahead = to.addr().wrapping_sub(from.addr());
    if ahead == 0 {
        return dest;
    }
    // SAFETY: every range lies inside the caller's `n` bytes, and the direction keeps bytes that are still to be read.
    unsafe {
        if ahead >= n && ahead.wrapping_neg() >= n {
            return libc::memcpy(dest, src, n);
        }
        if ahead < n {
            let mut left = n;
            while left >= 32 {
                left -= 32;
                copy_ends::<u128>(to.add(left), from.add(left), 32);
            }
            copy_short(to, from, left);
        } else {
            let mut done = 0;
            while n - done >= 32 {
                copy_ends::<u128>(to.add(done), from.add(done), 32);
                done += 32;
            }
            copy_short(to.add(done), from.add(done), n - done);
        }
    }
    dest
}

/// Copies `n < 32` bytes, which may overlap.
unsafe fn copy_short(to: *mut u8, from: *const u8, n: usize) {
    // SAFETY: the caller's; each type is at most `n` bytes long and at least half of it.
    unsafe {
        match n {
            0 => {}
            1 => copy_ends::<u8>(to, from, n),
            2..4 => copy_ends::<u16>(to, from, n),
            4..8 => copy_ends::<u32>(to, from, n),
            8..16 => copy_ends::<u64>(to, from, n),
            _ => copy_ends::<u128>(to, from, n),
        }
    }
}

/// Copies the first and the last `T` of `n` bytes, which may overlap: both are read before either is written.
unsafe fn copy_ends<T>(to: *mut u8, from: *const u8, n: usize) {
    let last = n - size_of::<T>();
    // SAFETY: the caller's; both values lie inside the `n` bytes. `MaybeUninit` keeps padding and pointers intact.
    unsafe {
        let start = from.cast::<MaybeUninit<T>>().read_unaligned();
        let end = from.add(last).cast::<MaybeUninit<T>>().read_unaligned();
        // Without it LLVM may compile the loops above into a call to `memmove`.
        compiler_fence(Ordering::SeqCst);
        to.cast::<MaybeUninit<T>>().write_unaligned(start);
        to.add(last).cast::<MaybeUninit<T>>().write_unaligned(end);
    }
}
