//! Native pointer publication. Only the implementations of `SharedValue`
//! in this module can decode the words in their invariant `PointerStorage`.
//! Ordinary handles hold shared references directly.

#![forbid(unsafe_code)]
use super::{ArenaPtr, PointerPair, PointerStorage};
use std::sync::atomic::AtomicPtr;

shared_pointer!([<'owner, T>] ArenaPtr<'owner, T>, atomic_ref::AtomicRef<'owner, T>,
    |p| Some(p.0),
    |value| ArenaPtr(value.expect("nonnull handle"))
);
shared_pointer!([<'owner, T>] Option<ArenaPtr<'owner, T>>, atomic_ref::AtomicRef<'owner, T>,
    |p| p.map(|p| p.0),
    |value| value.map(ArenaPtr)
);

// Both variants borrow for the lifetime carried by the cell. Compact stores
// the discriminant in an alignment bit, including for a null direct link.
#[derive(enum_ptr::EnumPtr)]
#[enum_ptr(copy)]
#[repr(C, usize)]
pub enum Selection<'owner, A, B> {
    Direct(Option<&'owner A>),
    Indirect(&'owner B),
}

impl<A, B> Copy for Selection<'_, A, B> {}
impl<A, B> Clone for Selection<'_, A, B> {
    fn clone(&self) -> Self {
        *self
    }
}

type Packed<'owner, A, B> = enum_ptr::Compact<Selection<'owner, A, B>>;

impl<'owner, A, B> PointerPair<'owner, A, B> {
    #[inline]
    fn pack(self) -> Packed<'owner, A, B> {
        match self {
            Self::Direct(p) => Selection::Direct(p.map(|p| p.0)),
            Self::Indirect(p) => Selection::Indirect(p.0),
        }
        .into()
    }

    #[inline]
    fn unpack(bits: Packed<'owner, A, B>) -> Self {
        match bits.extract() {
            Selection::Direct(p) => Self::Direct(p.map(ArenaPtr)),
            Selection::Indirect(p) => Self::Indirect(ArenaPtr(p)),
        }
    }
}

impl<'owner, A, B> crate::frozen::SharedValue for PointerPair<'owner, A, B> {
    type Storage = <Packed<'owner, A, B> as crate::frozen::SharedValue>::Storage;
    #[inline]
    fn store_new(self) -> Self::Storage {
        self.pack().store_new()
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        Self::unpack(Packed::load_from(cell))
    }
    #[inline]
    fn swap_into(self, cell: &Self::Storage) -> Self {
        Self::unpack(self.pack().swap_into(cell))
    }
    #[inline]
    fn store_into(self, cell: &Self::Storage) {
        self.pack().store_into(cell);
    }
}

impl<T: enum_ptr::Compactable> crate::frozen::SharedValue for enum_ptr::Compact<T>
where
    Self: Copy,
{
    // The compact value is Copy, so dropping the atomic can never be
    // necessary. Use pointer storage to preserve the borrow's provenance.
    type Storage =
        PointerStorage<Self, std::mem::ManuallyDrop<atomic_cell::AtomicCell<Self, AtomicPtr<()>>>>;

    #[inline]
    fn store_new(self) -> Self::Storage {
        PointerStorage(
            std::mem::ManuallyDrop::new(atomic_cell::AtomicCell::new(self)),
            std::marker::PhantomData,
            std::marker::PhantomData,
        )
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        cell.0.load()
    }

    #[inline]
    fn swap_into(self, cell: &Self::Storage) -> Self {
        cell.0.swap(self)
    }

    #[inline]
    fn store_into(self, cell: &Self::Storage) {
        cell.0.store(self);
    }
}
