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

/// A file borrow that can be replaced once by the record it describes.
///
/// Concurrent readers can race to construct a record. Only the winner's
/// handle is observable, including for subsequent writes to that record.
pub struct DeferredLink<'a, A, B>(<PointerPair<'a, A, B> as crate::frozen::SharedValue>::Storage);
impl<'a, A, B> DeferredLink<'a, A, B> {
    #[inline]
    pub fn new(source: ArenaPtr<'a, A>) -> Self {
        use crate::frozen::SharedValue;
        Self(PointerPair::<A, B>::Direct(Some(source)).store_new())
    }

    #[inline]
    pub fn resolved(record: &'a B) -> Self {
        use crate::frozen::SharedValue;
        Self(Packed::from(Selection::<A, B>::Indirect(record)).store_new())
    }
    #[inline]
    pub fn get(&self) -> Result<&'a B, ArenaPtr<'a, A>> {
        use crate::frozen::SharedValue;
        match PointerPair::load_from(&self.0) {
            PointerPair::Indirect(p) => Ok(p.into_ref()),
            PointerPair::Direct(p) => Err(p.expect("missing source")),
        }
    }

    pub fn publish(&self, record: ArenaPtr<'a, B>) -> &'a B {
        #[cfg(feature = "shared-graph")]
        assert!(!crate::sharedgraph::frozen(self), "direct write to a frozen seed cell");
        let result =
            self.0.0.fetch_update::<_, false>(|current| {
                match PointerPair::<A, B>::unpack(current) {
                    PointerPair::Direct(_) => Some(PointerPair::<A, B>::Indirect(record).pack()),
                    PointerPair::Indirect(_) => None,
                }
            });
        match result {
            Ok(_) => record.into_ref(),
            Err(current) => match PointerPair::unpack(current) {
                PointerPair::Indirect(winner) => winner.into_ref(),
                PointerPair::Direct(_) => unreachable!("source link did not advance"),
            },
        }
    }
}

/// A one-word immutable choice of two borrowed records.
pub struct FixedLink<'a, A, B>(Packed<'a, A, B>);

impl<'a, A, B> FixedLink<'a, A, B> {
    #[inline]
    pub fn new(value: PointerPair<'a, A, B>) -> Self {
        Self(value.pack())
    }

    #[inline]
    pub fn get(&self) -> PointerPair<'a, A, B> {
        PointerPair::unpack(self.0)
    }
}
