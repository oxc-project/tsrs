//! One optional direct handle or a handle to an auxiliary record.

use super::ArenaPtr;

/// Shared storage tags the low bit of the record pointer. Both targets
/// must be aligned to at least two bytes.
pub enum PointerPair<'owner, A, B> {
    Direct(Option<ArenaPtr<'owner, A>>),
    Indirect(ArenaPtr<'owner, B>),
}

impl<A, B> PartialEq for PointerPair<'_, A, B> {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Direct(a), Self::Direct(b)) => a == b,
            (Self::Indirect(a), Self::Indirect(b)) => a == b,
            _ => false,
        }
    }
}
impl<A, B> Eq for PointerPair<'_, A, B> {}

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

pub type PointerSlice<'a, T> = AlignedSlice<'a, ArenaPtr<'a, T>>;

/// A list of values with at least two-byte alignment.
/// Borrow an existing singleton slot and reserve a descriptor only for longer lists.
pub struct AlignedSlice<'a, T>(SliceLink<'a, T>);

type SliceLink<'a, T> = PointerPair<'a, T, &'a [T]>;

impl<T> Clone for AlignedSlice<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<T> Default for AlignedSlice<'_, T> {
    #[inline]
    fn default() -> Self {
        Self(PointerPair::Direct(None))
    }
}

impl<'a, T> AlignedSlice<'a, T> {
    #[inline]
    pub fn single(slot: &'a T) -> Self {
        Self(PointerPair::Direct(Some(ArenaPtr(slot))))
    }

    #[inline]
    pub fn new(db: &'a crate::arena::Graph<impl Sized>, items: &'a [T]) -> Self {
        match items {
            [] if std::ptr::eq(items, &[] as &[T]) => Self::default(),
            [only] => Self::single(only),
            _ => Self(PointerPair::Indirect(db.local().alloc_dropless(items))),
        }
    }

    // A missing list and an empty list are distinct in checker caches.
    // A noncanonical empty slice must keep its backing address too.
    #[inline]
    pub fn optional(db: &'a crate::arena::Graph<impl Sized>, items: Option<&'a [T]>) -> Self {
        match items {
            None => Self::default(),
            Some(items) if std::ptr::eq(items, &[] as &[T]) => {
                Self(PointerPair::Indirect(ArenaPtr(const { &(&[] as &[T]) })))
            }
            Some(items) => Self::new(db, items),
        }
    }

    #[inline]
    pub fn as_option(&self) -> Option<&'a [T]> {
        match self.0 {
            PointerPair::Direct(None) => None,
            PointerPair::Direct(Some(slot)) => Some(std::slice::from_ref(slot.into_ref())),
            PointerPair::Indirect(list) => Some(list.into_ref()),
        }
    }
    #[inline]
    pub fn get(&self) -> &'a [T] {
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

impl<'a, T> crate::frozen::SharedValue for AlignedSlice<'a, T> {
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

impl<T> PartialEq for AlignedSlice<'_, T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self.as_option(), other.as_option()) {
            (None, None) => true,
            (Some(a), Some(b)) => std::ptr::eq(a, b),
            _ => false,
        }
    }
}

/// A replaceable list with one to four existing pointer slots.
///
/// The array length replaces an allocated slice descriptor.
/// Each slot has at least four-byte alignment on the supported hosts.
pub struct ShortPointerList<'a, T>(crate::SharedCell<enum_ptr::Compact<ShortSlots<'a, T>>>);

#[derive(enum_ptr::EnumPtr)]
#[enum_ptr(copy)]
#[repr(C, usize)]
enum ShortSlots<'a, T> {
    One(&'a [ArenaPtr<'a, T>; 1]),
    Two(&'a [ArenaPtr<'a, T>; 2]),
    Three(&'a [ArenaPtr<'a, T>; 3]),
    Four(&'a [ArenaPtr<'a, T>; 4]),
}
impl<T> Copy for ShortSlots<'_, T> {}
impl<T> Clone for ShortSlots<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<'a, T> ShortPointerList<'a, T> {
    #[inline]
    fn pack(values: &'a [ArenaPtr<'a, T>]) -> enum_ptr::Compact<ShortSlots<'a, T>> {
        match values.len() {
            1 => ShortSlots::One(values.try_into().unwrap()),
            2 => ShortSlots::Two(values.try_into().unwrap()),
            3 => ShortSlots::Three(values.try_into().unwrap()),
            4 => ShortSlots::Four(values.try_into().unwrap()),
            _ => panic!("expected one to four pointer slots"),
        }
        .into()
    }
    #[inline]
    pub fn new(values: &'a [ArenaPtr<'a, T>]) -> Self {
        Self(crate::SharedCell::new(Self::pack(values)))
    }
    #[inline]
    pub fn get(&self) -> &'a [ArenaPtr<'a, T>] {
        match self.0.get().extract() {
            ShortSlots::One(a) => a,
            ShortSlots::Two(a) => a,
            ShortSlots::Three(a) => a,
            ShortSlots::Four(a) => a,
        }
    }
    #[inline]
    pub fn set(&self, values: &'a [ArenaPtr<'a, T>]) {
        self.0.set(Self::pack(values));
    }
}
