//! One optional direct handle or a handle to an auxiliary record.

use super::ArenaPtr;

/// Shared storage tags the low bit of the record pointer. Both targets
/// must be aligned to at least two bytes.
pub enum PointerPair<'owner, A, B> {
    Direct(Option<ArenaPtr<'owner, A>>),
    Indirect(ArenaPtr<'owner, B>),
}

impl<A, B> Copy for PointerPair<'_, A, B> {}

impl<A, B> Clone for PointerPair<'_, A, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, B> Default for PointerPair<'_, A, B> {
    fn default() -> Self {
        Self::Direct(None)
    }
}

/// A list of graph handles that is normally empty or a singleton.
/// Borrow an existing singleton slot and reserve a descriptor only for longer lists.
pub struct PointerSlice<'a, T>(SliceLink<'a, T>);

type SliceLink<'a, T> = PointerPair<'a, ArenaPtr<'a, T>, &'a [ArenaPtr<'a, T>]>;

impl<T> Clone for PointerSlice<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<T> Default for PointerSlice<'_, T> {
    #[inline]
    fn default() -> Self {
        Self(PointerPair::Direct(None))
    }
}

impl<'a, T> PointerSlice<'a, T> {
    #[inline]
    pub fn single(slot: &'a ArenaPtr<'a, T>) -> Self {
        Self(PointerPair::Direct(Some(ArenaPtr(slot))))
    }

    #[inline]
    pub fn new(db: &'a crate::arena::Graph<impl Sized>, items: &'a [ArenaPtr<'a, T>]) -> Self {
        match items {
            [] => Self::default(),
            [only] => Self::single(only),
            _ => Self(PointerPair::Indirect(db.local().alloc_dropless(items))),
        }
    }

    #[inline]
    pub fn get(&self) -> &'a [ArenaPtr<'a, T>] {
        match self.0 {
            PointerPair::Direct(None) => &[],
            PointerPair::Direct(Some(slot)) => std::slice::from_ref(slot.into_ref()),
            PointerPair::Indirect(list) => list.into_ref(),
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[inline]
    pub fn is_long(&self) -> bool {
        let items = self.get();
        items.len() > usize::from(u16::MAX) || items.as_ptr().addr() >> 48 != 0
    }
}

impl<'a, T> crate::frozen::SharedValue for PointerSlice<'a, T> {
    type Storage = <SliceLink<'a, T> as crate::frozen::SharedValue>::Storage;
    #[inline]
    fn store_new(self) -> Self::Storage {
        self.0.store_new()
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        Self(PointerPair::load_from(cell))
    }
    #[inline]
    fn store_into(self, cell: &Self::Storage) {
        self.0.store_into(cell);
    }
    #[inline]
    fn swap_into(self, cell: &Self::Storage) -> Self {
        Self(self.0.swap_into(cell))
    }
}
