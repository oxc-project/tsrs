//! Checked access to mutable symbol tables and fields of legacy arena records.

#![forbid(unsafe_code)]

use atomic_refcell::{AtomicRef, AtomicRefCell, AtomicRefMut};
use std::fmt;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

pub type FrozenRef<'a, T> = AtomicRef<'a, T>;
pub type FrozenRefMut<'a, T> = AtomicRefMut<'a, T>;

/// Shared readers and one exclusive writer. Conflicts are programming errors.
/// Waiting for another guard here would deadlock on reentrant compiler calls.
#[derive(Default)]
pub struct FrozenCell<T> {
    value: AtomicRefCell<T>,
}

impl<T> FrozenCell<T> {
    #[inline]
    pub fn new(value: T) -> Self {
        Self { value: AtomicRefCell::new(value) }
    }

    #[inline]
    pub fn borrow(&self) -> FrozenRef<'_, T> {
        self.value.try_borrow().expect("FrozenCell already mutably borrowed")
    }

    #[inline]
    pub fn borrow_mut(&self) -> FrozenRefMut<'_, T> {
        crate::ptr::shared_check::assert_not_shared(self, "FrozenCell");
        #[cfg(feature = "shared-graph")]
        assert!(!crate::sharedgraph::frozen(self), "write to a frozen seed table");
        self.value.try_borrow_mut().expect("FrozenCell already borrowed")
    }

    #[inline]
    pub fn replace(&self, value: T) -> T {
        std::mem::replace(&mut *self.borrow_mut(), value)
    }
}

impl<T: fmt::Debug> fmt::Debug for FrozenCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FrozenCell").field(&*self.borrow()).finish()
    }
}

/// `Cell<T>` for fields of shared arena objects (binder symbols) that only their owner writes: after binding,
/// checkers write these fields only on objects they created themselves (transient symbols).
///
/// Checked builds verify that with `shared_check` (`TSRS_CHECK_SHARED=1`); fields are synchronized even without these extra checks.
#[repr(transparent)]
#[derive(Default)]
pub struct OwnedCell<T: SharedValue>(crate::sharedgraph::OvExact<T>);

impl<T: SharedValue> OwnedCell<T> {
    #[inline]
    pub fn new(value: T) -> OwnedCell<T> {
        OwnedCell(crate::sharedgraph::OvExact::new(value))
    }
}

// Shared graph (`sharedgraph`): a checker-created symbol or node of the frozen seed is read through the
// current checker's overlay, and its writes go there.
impl<T: SharedValue> OwnedCell<T> {
    #[inline]
    pub fn set(&self, value: T)
    where
        T: Send,
    {
        crate::ptr::shared_check::assert_not_shared(self, "OwnedCell");

        self.0.set(value);
    }

    #[inline]
    pub fn get(&self) -> T {
        self.0.get()
    }
}

impl<T: SharedValue + fmt::Debug> fmt::Debug for OwnedCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.get().fmt(f)
    }
}

/// Shared storage must preserve provenance as well as the value. Pointer-like
/// records supply their own storage in ptr.rs. Wide fields use checked borrows.
pub trait SharedValue: Clone {
    type Storage;
    fn store_new(self) -> Self::Storage;
    fn load_from(cell: &Self::Storage) -> Self;
    fn store_into(self, cell: &Self::Storage);
    #[must_use]
    fn swap_into(self, cell: &Self::Storage) -> Self;
}

#[repr(transparent)]
pub struct SharedCell<T: SharedValue>(T::Storage, PhantomData<T>);

impl<T: SharedValue> SharedCell<T> {
    #[inline]
    pub fn new(value: T) -> Self {
        Self(value.store_new(), PhantomData)
    }
    #[inline]
    pub fn set(&self, value: T) {
        #[cfg(feature = "shared-graph")]
        assert!(!crate::sharedgraph::frozen(self), "direct write to a frozen seed cell");
        value.store_into(&self.0);
    }
    #[inline]
    pub fn replace(&self, value: T) -> T {
        #[cfg(feature = "shared-graph")]
        assert!(!crate::sharedgraph::frozen(self), "direct write to a frozen seed cell");
        value.swap_into(&self.0)
    }
    #[inline]
    pub fn take(&self) -> T
    where
        T: Default,
    {
        self.replace(T::default())
    }
    #[inline]
    pub fn get(&self) -> T {
        T::load_from(&self.0)
    }
}

impl<T: SharedValue + Default> Default for SharedCell<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: SharedValue> Clone for SharedCell<T> {
    fn clone(&self) -> Self {
        Self::new(self.get())
    }
}

impl<T: SharedValue + fmt::Debug> fmt::Debug for SharedCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

/// Checked storage for records that do not have a native atomic representation.
#[macro_export]
macro_rules! shared_fallback {
    ($ty:ty) => { impl $crate::frozen::SharedValue for $ty { $crate::shared_fallback!(@body); } };
    (@body) => { $crate::shared_fallback!(@methods, |cell| *cell.borrow()); };
    (@clone) => { $crate::shared_fallback!(@methods, |cell| cell.borrow().clone()); };
    (@methods, |$cell:ident| $read:expr) => {
        type Storage = $crate::FrozenCell<Self>;
        #[inline]
        fn store_new(self) -> Self::Storage { $crate::FrozenCell::new(self) }
        #[inline]
        fn load_from($cell: &Self::Storage) -> Self { $read }
        #[inline]
        fn store_into(self, cell: &Self::Storage) { *cell.borrow_mut() = self; }
        #[inline]
        fn swap_into(self, cell: &Self::Storage) -> Self { cell.replace(self) }
    };
}

impl<T> SharedValue for &[T] {
    crate::shared_fallback!(@body);
}
impl SharedValue for &str {
    crate::shared_fallback!(@body);
}
crate::shared_fallback!(u128);
crate::shared_fallback!(Option<crate::TextRange>);

/// A 32-bit bitset with no payload or pointer.
///
/// These flags are independent metadata. Ownership transfer and publication happen at the enclosing
/// compiler phase boundary. Never use this for a ready bit or a pointer.
#[macro_export]
macro_rules! shared_flags {
    ($($ty:ty),+ $(,)?) => {$(
        impl $crate::frozen::SharedValue for $ty {
            type Storage = std::sync::atomic::AtomicU32;
            #[inline]
            fn store_new(self) -> Self::Storage { Self::Storage::new(self.bits()) }
            #[inline]
            fn load_from(cell: &Self::Storage) -> Self {
                // The enclosing phase publishes objects independently of these bits.
                Self::from_bits_retain(cell.load(std::sync::atomic::Ordering::Relaxed))
            }
            #[inline]
            fn store_into(self, cell: &Self::Storage) {
                // A flag change never publishes a reference or signals readiness.
                cell.store(self.bits(), std::sync::atomic::Ordering::Relaxed);
            }
            #[inline]
            fn swap_into(self, cell: &Self::Storage) -> Self {
                // Only the flag word itself needs to be exchanged atomically.
                Self::from_bits_retain(cell.swap(self.bits(), std::sync::atomic::Ordering::Relaxed))
            }
        }
    )+};
}

// Use only for fully initialized scalar values without pointer provenance.
#[doc(hidden)]
pub use crossbeam_utils::atomic::AtomicCell as ScalarCell;

#[macro_export]
macro_rules! shared_scalar {
    ($($ty:ty),+ $(,)?) => {$(
        const _: () = assert!($crate::frozen::ScalarCell::<$ty>::is_lock_free());
        impl $crate::frozen::SharedValue for $ty {
            // AtomicCell implements Drop even for Copy scalars. Here its
            // destructor is empty. Suppress it so an arena need not record
            // a destructor for each enclosing object.
            type Storage = std::mem::ManuallyDrop<$crate::frozen::ScalarCell<Self>>;
            #[inline]
            fn store_new(self) -> Self::Storage {
                std::mem::ManuallyDrop::new($crate::frozen::ScalarCell::new(self))
            }
            #[inline]
            fn load_from(cell: &Self::Storage) -> Self { cell.load() }
            #[inline]
            fn store_into(self, cell: &Self::Storage) { cell.store(self); }
            #[inline]
            fn swap_into(self, cell: &Self::Storage) -> Self { cell.swap(self) }
        }
    )+};
}
crate::shared_scalar!(
    crate::Tristate,
    crate::LanguageVariant,
    crate::ScriptKind,
    u8,
    u16,
    u32,
    usize,
    i32,
    isize,
    bool,
    Option<std::num::NonZeroU32>
);

// On i686 a u64 only needs four-byte alignment. Give the shared word
// the alignment of the atomic itself, with the same ordering as AtomicCell.
impl SharedValue for u64 {
    type Storage = AtomicU64;
    #[inline]
    fn store_new(self) -> Self::Storage {
        AtomicU64::new(self)
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        // Observe the state published with this value by a store or swap.
        cell.load(Ordering::Acquire)
    }
    #[inline]
    fn store_into(self, cell: &Self::Storage) {
        // Publish preceding writes to readers of this value.
        cell.store(self, Ordering::Release);
    }
    #[inline]
    fn swap_into(self, cell: &Self::Storage) -> Self {
        // Acquire the previous publication and release the replacement.
        cell.swap(self, Ordering::AcqRel)
    }
}

// A tag and one compressed handle make one initialized word. The plain
// representation contains a real pointer, which must stay typed.
#[cfg(compressed_ptrs)]
#[macro_export]
macro_rules! shared_record {
    ($ty:ty) => {
        $crate::shared_scalar!($ty);
    };
}
#[cfg(not(compressed_ptrs))]
#[macro_export]
macro_rules! shared_record {
    ($ty:ty) => {
        $crate::shared_fallback!($ty);
    };
}
