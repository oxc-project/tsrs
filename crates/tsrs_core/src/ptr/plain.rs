//! Native pointer publication. Only the implementations of `SharedValue`
//! in this module can decode the words in their invariant `PointerStorage`.
//! Ordinary handles hold shared references directly.

#[cfg(target_pointer_width = "64")]
use super::HeaderLink;
use super::{ArenaPtr, PointerPair, PointerStorage};
use std::{ptr::NonNull, sync::atomic::AtomicPtr};

#[inline]
fn publish<T>(p: ArenaPtr<'_, T>) -> *mut T {
    std::ptr::from_ref(p.0).cast_mut()
}

// Bind the decoded reference to the lifetime carried by the stored value,
// independently of how long the atomic cell itself is borrowed.
trait Published<'owner> {}
impl<'owner, T> Published<'owner> for ArenaPtr<'owner, T> {}
impl<'owner, T> Published<'owner> for Option<ArenaPtr<'owner, T>> {}
impl<'owner, A, B> Published<'owner> for PointerPair<'owner, A, B> {}
#[cfg(target_pointer_width = "64")]
impl<'owner, T> Published<'owner> for HeaderLink<'owner, T> {}

#[inline]
#[expect(
    unsafe_code,
    reason = "recover the typed borrow published in the matching pointer storage"
)]
fn read_published<'owner, T>(
    _: &PointerStorage<impl Published<'owner>, impl Sized>,
    ptr: NonNull<T>,
) -> ArenaPtr<'owner, T> {
    // SAFETY: the private decoders below read only pointers published from
    // a shared reference of this type and lifetime. The matching storage
    // preserves both, and each decoder removes its own tags with map_addr.
    ArenaPtr(unsafe { ptr.as_ref() })
}

shared_pointer!([<'owner, T>] ArenaPtr<'owner, T>, AtomicPtr<T>,
    |p| publish(p),
    |ptr, origin| read_published(origin, NonNull::new(ptr).expect("nonnull handle"))
);
shared_pointer!([<'owner, T>] Option<ArenaPtr<'owner, T>>, AtomicPtr<T>,
    |p| p.map_or(std::ptr::null_mut(), publish),
    |ptr, origin| NonNull::new(ptr).map(|p| read_published(origin, p))
);

impl<A, B> PointerPair<'_, A, B> {
    #[inline]
    fn pack(self) -> *mut () {
        const { assert!(std::mem::align_of::<A>() >= 2 && std::mem::align_of::<B>() >= 2) };
        match self {
            Self::Direct(None) => std::ptr::null_mut(),
            Self::Direct(Some(p)) => publish(p).cast(),
            Self::Indirect(p) => publish(p).cast::<()>().map_addr(|addr| addr | 1),
        }
    }

    // Only the private, invariant PointerStorage for this pair supplies a
    // pointer. Clear the tag without losing the original pointer's provenance.
    #[inline]
    fn unpack(origin: &PointerStorage<Self, AtomicPtr<()>>, ptr: *mut ()) -> Self {
        let Some(raw) = NonNull::new(ptr.map_addr(|addr| addr & !1)) else {
            return Self::Direct(None);
        };
        if ptr.addr() & 1 == 0 {
            Self::Direct(Some(read_published(origin, raw.cast())))
        } else {
            Self::Indirect(read_published(origin, raw.cast()))
        }
    }
}

shared_pointer!([<'owner, A, B>] PointerPair<'owner, A, B>, AtomicPtr<()>,
    |pair| pair.pack(),
    |ptr, origin| Self::unpack(origin, ptr)
);

#[cfg(target_pointer_width = "64")]
impl<T> HeaderLink<'_, T> {
    const PARENT_BITS: u32 = usize::BITS - Self::METADATA_BITS;

    #[inline]
    fn pack(self) -> *mut () {
        const { assert!(std::mem::align_of::<T>() >= 8) };
        let ptr = self.parent().map_or(std::ptr::null_mut(), |p| publish(p).cast::<()>());
        assert_eq!(ptr.addr() >> 48, 0, "parent pointer exceeds 48 bits");
        ptr.map_addr(|addr| (addr >> 3) | ((self.metadata() as usize) << Self::PARENT_BITS))
    }

    // Only the private PointerStorage of this exact type can supply the
    // packed pointer. Both address transformations preserve its provenance.
    #[inline]
    fn unpack(origin: &PointerStorage<Self, AtomicPtr<()>>, ptr: *mut ()) -> Self {
        let metadata = (ptr.addr() >> Self::PARENT_BITS) as u32;
        let target = ptr.map_addr(|addr| (addr & ((1 << Self::PARENT_BITS) - 1)) << 3);
        let parent = NonNull::new(target.cast::<T>()).map(|p| read_published(origin, p));
        Self::new(parent, metadata)
    }
}

#[cfg(target_pointer_width = "64")]
shared_pointer!([<'owner, T>] HeaderLink<'owner, T>, AtomicPtr<()>,
    |link| link.pack(), |ptr, origin| Self::unpack(origin, ptr)
);
