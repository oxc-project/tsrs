//! Borrowed arena handles and Go-style heap pointers for the port.
//!
//! `P<'db, T>` is a copyable borrow of a record. Allocation requires a graph
//! or a region and every handle keeps the owner's lifetime. A reference
//! obtained through `get` also borrows the handle. Consuming a copy with
//! `into_ref` recovers the shared borrow of the allocation.
//! Equality, hashing and ordering are by identity, like Go pointers. With compressed pointers (the default on
//! 64-bit Unix, `cfg(compressed_ptrs)`) a `P<T>` is a 32-bit handle: the value's offset in 8-byte units from the one
//! reserved range every arena allocates from (`reserve`). Handles are position independent: nothing that stores a
//! `P` (or its `to_bits` / `key`) stores an address.
//!
//! Sharing a handle between threads requires the referent to implement Sync.
//! Fields of shared arena objects use checked cells for interior mutation.

use crate::arena::{self, ThreadArena, with_current as with_arena};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;

thread_local! {
    /// The thread's own arena, set on first use (`own_arena`) and cleared by `release_own_arena`.
    static ARENA: std::cell::Cell<Option<&'static ThreadArena>> = const { std::cell::Cell::new(None) };
}

/// Whether this thread currently holds a permanent arena. Checking the
/// lease does not acquire one or change the current allocation target.
pub fn has_thread_arena() -> bool {
    ARENA.get().is_some()
}

/// The thread's scope stack has been cleared. Even forgotten guards no
/// longer name this arena, so the next worker may take it over.
pub(crate) fn release_at_exit() {
    if let Some(a) = ARENA.take() {
        arena::give_spare_arena(a);
    }
}

fn new_thread_arena() -> &'static ThreadArena {
    let arena = ThreadArena::new();
    #[cfg(any(debug_assertions, feature = "checked-cells"))]
    shared_check::register(arena);
    crate::memsplit::register_arena(arena);
    arena
}

/// The current thread's own arena (never freed): on first use, an arena that a thread done allocating gave back
/// (`release_own_arena`), else a new one.
pub(crate) fn own_arena() -> &'static ThreadArena {
    ARENA.with(|c| {
        if let Some(a) = c.get() {
            a
        } else {
            let a = arena::take_spare_arena().unwrap_or_else(new_thread_arena);
            c.set(Some(a));
            // A late TLS destructor that allocates after handoff keeps its new arena.
            arena::register_thread_arena();
            a
        }
    })
}

/// Hands the calling thread's own arena to the next thread that needs one, for a thread that is done
/// allocating. File and checker graphs have their own worker storage.
///
/// That thread continues in the arena's current chunk, whose unused end is resident when the chunk has
/// transparent huge pages (the partly used 2 MiB block under the finger), instead of starting a chunk of its
/// own (notes/mem-linux-residency-32.md). The arena's objects stay where they are; the next owner only
/// allocates past the finger and can take the arena's typed reuse tokens. An allocation on this thread
/// afterwards takes another arena. An active scope or diagnostic route keeps its arena.
pub fn release_own_arena() {
    let Some(a) = ARENA.with(std::cell::Cell::get) else {
        return;
    };
    if !arena::no_scope_open() {
        return;
    }
    ARENA.with(|c| c.set(None));
    arena::give_spare_arena(a);
}

/// Test where a live value was allocated before caching it locally.
#[inline]
pub fn allocated_here<T>(value: ArenaPtr<'_, T>) -> bool {
    with_arena(|a| a.owns(value.addr()))
}

/// Keep a lazy cache entry alive as long as its owner.
///
/// Use the active allocator if it is permanent or owns the object. Prefer an
/// enclosing region holding that object, falling back to the thread arena.
/// This only routes new allocations. References stored in the entry must
/// independently remain live.
#[inline]
pub fn enter_cache_owner<T>(owner: &T) -> Option<arena::RegionScope> {
    arena::enter_cache_owner(std::ptr::from_ref(owner).addr())
}

/// Save a typed reuse token in the active allocator. A private token type
/// prevents unrelated callers from populating or reading the same bin.
/// The object stays initialized and registered for destruction.
#[inline]
pub fn keep_for_reuse<T: Copy + Send + 'static>(class: u8, value: T) {
    with_arena(|a| a.keep(class, value));
}

/// Take one token from the same allocator, type and class.
#[inline]
pub fn take_for_reuse<T: Copy + Send + 'static>(class: u8) -> Option<T> {
    with_arena(|a| a.reuse(class))
}

#[expect(
    clippy::unused_self,
    reason = "The handle selects the token type. Tokens stay with the active arena across handoffs."
)]
impl<T: Copy + Send + 'static> arena::ReuseCache<T> {
    /// Return a token only if its live object belongs to the active arena.
    #[inline]
    pub fn keep_local<U>(&self, class: u8, object: P<'_, U>, token: T) {
        with_arena(|arena| {
            if arena.owns(object.addr()) {
                arena.keep(class, token);
            }
        });
    }

    /// Take a token from the active arena's bin, shared with `take_for_reuse`.
    #[inline]
    pub fn take(&self, class: u8) -> Option<T> {
        with_arena(|arena| arena.reuse(class))
    }
}

/// A handle borrowing its allocation's owner. Copies carry the same lifetime.
/// The representation retains pointer provenance on plain-pointer targets.
#[cfg(not(compressed_ptrs))]
#[repr(transparent)]
pub struct ArenaPtr<'owner, T: ?Sized>(&'owner T);

/// Handle of an arena value: its offset from `reserve::base()` in 8-byte units (notes/mem-pointer-compression.md).
/// Never 0; `Option<P<T>>` is 4 bytes too.
#[cfg(compressed_ptrs)]
#[repr(transparent)]
pub struct ArenaPtr<'owner, T: ?Sized>(std::num::NonZeroU32, std::marker::PhantomData<&'owner T>);

/// A graph handle. Each copy borrows its allocation's owner.
pub type P<'db, T> = ArenaPtr<'db, T>;

impl<T: Send> P<'static, T> {
    pub fn new_permanent(value: T) -> Self {
        own_arena().alloc(value)
    }
}
impl<'db, T: Send> P<'db, T> {
    pub fn new_owned(db: &'db crate::arena::GraphArena<impl Sized>, value: T) -> Self
    where
        T: 'static,
    {
        db.local().alloc_owned(value)
    }

    /// Allocate a record without drop glue in this graph.
    #[inline]
    pub fn new(db: &'db crate::arena::GraphArena<impl Sized>, value: T) -> P<'db, T> {
        db.local().alloc_dropless(value)
    }
}

impl<'owner, T> ArenaPtr<'owner, T> {
    /// Only the arena can produce this aligned allocation.
    #[inline]
    pub(crate) fn from_allocation(block: arena::Allocation<'owner, T>) -> Self {
        Self::from_aligned(block.get())
    }

    // Only called for an arena allocation or its aligned, nonempty payload
    // at publication. A later reborrow can carry narrower access rights,
    // even if its address is in the reservation.
    #[inline]
    #[cfg_attr(
        compressed_ptrs,
        expect(
            clippy::verbose_bit_mask,
            reason = "the mask directly documents the arena's 8-byte alignment invariant"
        )
    )]
    fn from_aligned(r: &'owner T) -> Self {
        #[cfg(compressed_ptrs)]
        {
            let off = std::ptr::from_ref::<T>(r).addr().wrapping_sub(crate::reserve::address());
            debug_assert!(
                off < crate::reserve::RESERVE && off & 7 == 0 && off != 0,
                "arena allocation outside the reservation"
            );
            // The first granule is reserved. Keep the zero niche checked even
            // in optimized builds so a bad cursor cannot create a null handle.
            let units = (off >> crate::reserve::UNIT_SHIFT) as u32;
            ArenaPtr(
                std::num::NonZeroU32::new(units).expect("arena handle in first granule"),
                std::marker::PhantomData,
            )
        }
        #[cfg(not(compressed_ptrs))]
        ArenaPtr(r)
    }
}

#[cfg(not(compressed_ptrs))]
impl<'owner, T: ?Sized> ArenaPtr<'owner, T> {
    /// Borrow the value through this handle.
    #[inline]
    pub fn get(&self) -> &T {
        self.into_ref()
    }

    /// Recover the original shared borrow. It cannot outlive the allocation's owner.
    #[inline]
    pub fn into_ref(self) -> &'owner T {
        self.0
    }

    #[inline]
    pub fn addr(self) -> usize {
        std::ptr::from_ref(self.0).addr()
    }

    /// Position-independent bits for packed words: the address here, the offset from the arena base in compressed
    /// mode. 8-aligned when `T` is (always with compressed pointers, where `p_layout` pads every target to 8), and below
    /// 2^48 (user-space addresses are below 2^48 on every supported platform), so callers may keep tags in the low 3
    /// bits of 8-aligned types and in the high 16 bits.
    #[inline]
    pub fn to_bits(self) -> usize {
        self.addr()
    }
}

#[cfg(compressed_ptrs)]
impl<'owner, T: ?Sized> ArenaPtr<'owner, T> {
    /// Borrow the value through this handle.
    #[inline]
    pub fn get(&self) -> &T
    where
        T: Sized,
    {
        self.into_ref()
    }

    /// Recover the original shared borrow. It cannot outlive the allocation's owner.
    #[inline]
    #[expect(
        unsafe_code,
        reason = "restore a published borrow from its offset within the reservation"
    )]
    pub fn into_ref(self) -> &'owner T
    where
        T: Sized,
    {
        // SAFETY: every handle borrows a published arena allocation.
        // The sole write of the mapping therefore precedes this
        // read. Address replacement keeps that mapping's provenance, and
        // the original borrow guarantees a live T at this offset.
        unsafe { &*crate::reserve::base_slot().read().with_addr(self.addr()).cast::<T>() }
    }

    /// The object's address.
    #[inline]
    pub fn addr(self) -> usize {
        crate::reserve::address() + self.to_bits()
    }

    /// See the pointer-mode `to_bits`: here the byte offset from the base.
    #[inline]
    pub fn to_bits(self) -> usize {
        (self.0.get() as usize) << crate::reserve::UNIT_SHIFT
    }
}

/// The narrowest integer that identifies a `P` (`P::key`): the handle in compressed mode, else the address.
#[cfg(compressed_ptrs)]
pub type PKey = u32;
#[cfg(not(compressed_ptrs))]
pub type PKey = usize;

#[inline]
pub fn key_to_usize(key: PKey) -> usize {
    #[cfg(compressed_ptrs)]
    {
        key as usize
    }
    #[cfg(not(compressed_ptrs))]
    {
        key
    }
}

impl<T: ?Sized> ArenaPtr<'_, T> {
    /// Nonzero identity for tables keyed by object. Equality and hashing agree with `P`.
    #[inline]
    pub fn key(self) -> PKey {
        #[cfg(compressed_ptrs)]
        return self.0.get();
        #[cfg(not(compressed_ptrs))]
        return self.addr();
    }

    /// `key` of an optional pointer, 0 for `None`.
    #[inline]
    pub fn key_opt(p: Option<Self>) -> PKey {
        p.map_or(0, Self::key)
    }

    /// `to_bits` of an optional pointer, 0 for `None`.
    #[inline]
    pub fn to_bits_opt(p: Option<Self>) -> usize {
        p.map_or(0, Self::to_bits)
    }
}

impl<T: ?Sized> Clone for ArenaPtr<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: ?Sized> Copy for ArenaPtr<'_, T> {}

#[cfg(not(compressed_ptrs))]
impl<T: ?Sized> Deref for ArenaPtr<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        self.get()
    }
}

#[cfg(compressed_ptrs)]
impl<T> Deref for ArenaPtr<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        self.get()
    }
}

#[cfg(not(compressed_ptrs))]
impl<T: ?Sized> PartialEq for ArenaPtr<'_, T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.addr() == other.addr()
    }
}
#[cfg(compressed_ptrs)]
impl<T: ?Sized> PartialEq for ArenaPtr<'_, T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl<T: ?Sized> Eq for ArenaPtr<'_, T> {}

impl<T: ?Sized> Hash for ArenaPtr<'_, T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        #[cfg(not(compressed_ptrs))]
        state.write_usize(self.addr());
        #[cfg(compressed_ptrs)]
        state.write_u32(self.0.get());
    }
}

impl<T: ?Sized> PartialOrd for ArenaPtr<'_, T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T: ?Sized> Ord for ArenaPtr<'_, T> {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        #[cfg(not(compressed_ptrs))]
        return self.addr().cmp(&other.addr());
        #[cfg(compressed_ptrs)]
        return self.0.cmp(&other.0);
    }
}

/// Prints the address (the handle in compressed mode) only: arena graphs are cyclic, so a structural Debug would
/// recurse forever.
impl<T: ?Sized> fmt::Debug for ArenaPtr<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(not(compressed_ptrs))]
        return write!(f, "P({:#x})", self.addr());
        #[cfg(compressed_ptrs)]
        return write!(f, "P(#{:#x})", self.0.get());
    }
}

/// A pointer to a `static` with `P`'s identity semantics (eq / hash / order by address): for Go package-level
/// `*T` variables such as the emit helpers, which a compressed `P` cannot point to.
#[repr(transparent)]
pub struct SP<T: 'static>(&'static T);

impl<T> SP<T> {
    #[inline]
    pub const fn from_static(r: &'static T) -> SP<T> {
        SP(r)
    }

    #[inline]
    fn addr(self) -> usize {
        std::ptr::from_ref::<T>(self.0) as usize
    }
}

impl<T> Clone for SP<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for SP<T> {}
impl<T> Deref for SP<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        self.0
    }
}
impl<T> PartialEq for SP<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}
impl<T> Eq for SP<T> {}
impl<T> Hash for SP<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_usize(self.addr());
    }
}
impl<T> fmt::Debug for SP<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SP({:#x})", self.addr())
    }
}

pub type PackedStr<'db> = PackedText<'db>;
pub type ThinSlice<'db, T, E = std::convert::Infallible> = PackedSlice<'db, T, E>;

/// An immutable string borrow in eight bytes. On 64-bit targets the upper
/// 16 bits store the length, or a marker for an out-of-line descriptor.
#[derive(Clone)]
#[cfg(target_pointer_width = "64")]
pub struct PackedText<'a>(PackedSlice<'a, u8>);

/// A string borrow already fits in eight bytes on 32-bit targets.
#[derive(Clone)]
#[cfg(target_pointer_width = "32")]
pub struct PackedText<'a>(&'a str);

impl<'db> PackedStr<'db> {
    pub const fn empty() -> Self {
        #[cfg(target_pointer_width = "64")]
        {
            Self(PackedSlice::from_pointer(std::ptr::dangling_mut()))
        }
        #[cfg(target_pointer_width = "32")]
        {
            Self("")
        }
    }
    #[inline]
    pub fn new(db: &'db crate::arena::GraphArena<impl Sized>, text: &'db str) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self(PackedSlice::new(db, text.as_bytes()));
        #[cfg(target_pointer_width = "32")]
        {
            let _ = db;
            Self(text)
        }
    }
}

impl<'a> PackedText<'a> {
    /// Borrow the input bytes. Store an overflow descriptor with the graph.
    #[inline]
    pub fn new_in<T>(storage: &'a arena::RecordArena<T>, text: &'a str) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self(PackedSlice::new_in(storage, text.as_bytes()));
        #[cfg(target_pointer_width = "32")]
        {
            let _ = storage;
            Self(text)
        }
    }

    #[cfg(target_pointer_width = "32")]
    #[inline]
    pub fn as_str(&self) -> &'a str {
        self.0
    }
}

#[cfg(target_pointer_width = "64")]
impl<'a> PackedText<'a> {
    #[inline]
    #[expect(
        clippy::disallowed_methods,
        unsafe_code,
        reason = "PackedText only stores UTF-8 from str. Rechecking costs 5% more instructions (notes/lint-paydown-compiler.md)."
    )]
    pub fn as_str(&self) -> &'a str {
        // SAFETY: only slices borrowed from str enter this wrapper. Its
        // atomic storage is private to PackedText and preserves the slice.
        unsafe { std::str::from_utf8_unchecked(self.0.get()) }
    }
}

impl fmt::Debug for PackedText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}

/// A slice borrow in eight bytes.
///
/// The 64-bit representation stores the length above the address. Aligned
/// elements leave the low bit free for overflow descriptors. Byte-aligned
/// elements reserve length 65535 instead.
/// Both forms preserve the original slice's pointer and length. A
/// caller may also keep an alternative in the overflow descriptor,
/// for example a lazy list in place of an eager slice.
#[cfg(target_pointer_width = "64")]
pub struct PackedSlice<'a, T, E = std::convert::Infallible>(
    std::sync::atomic::AtomicPtr<()>,
    std::marker::PhantomData<&'a Result<&'a [T], E>>,
);

#[cfg(target_pointer_width = "64")]
impl<T, E> PackedSlice<'_, T, E> {
    // AtomicPtr retains provenance across thread handoff. This word is
    // immutable after construction. The slice borrow controls Send and Sync.
    #[inline]
    const fn from_pointer(pointer: *mut ()) -> Self {
        Self(std::sync::atomic::AtomicPtr::new(pointer), std::marker::PhantomData)
    }

    #[inline]
    fn pointer(&self) -> *mut () {
        // Relaxed: this descriptor is immutable. Its owner publishes the borrow.
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// A slice already fits in eight bytes on 32-bit targets.
#[cfg(target_pointer_width = "32")]
pub struct PackedSlice<'a, T, E = std::convert::Infallible>(Result<&'a [T], E>);

impl<'db, T> ThinSlice<'db, T> {
    #[inline]
    pub fn new(db: &'db crate::arena::GraphArena<impl Sized>, items: &'db [T]) -> Self {
        Self::from_slice(db, items)
    }
}

impl<'a, T> PackedSlice<'a, T> {
    /// Borrow the input elements. Store an overflow descriptor with the graph.
    #[inline]
    pub fn new_in<U>(storage: &'a arena::RecordArena<U>, items: &'a [T]) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(items, |s| storage.alloc_ref_dropless(Ok(s)));
        #[cfg(target_pointer_width = "32")]
        {
            let _ = storage;
            Self(Ok(items))
        }
    }

    #[inline]
    pub fn get(&self) -> &'a [T] {
        match self.try_get() {
            Ok(items) => items,
            Err(never) => match never {},
        }
    }
}

impl<'a, T, E: Copy> PackedSlice<'a, T, E> {
    /// Borrow a slice with an optional alternate representation.
    #[inline]
    pub fn from_slice(db: &'a crate::arena::GraphArena<impl Sized>, items: &'a [T]) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(items, |s| db.local().alloc_ref_dropless(Ok(s)));
        #[cfg(target_pointer_width = "32")]
        {
            let _ = db;
            Self(Ok(items))
        }
    }

    #[inline]
    pub fn alternate_in<U>(storage: &'a arena::RecordArena<U>, value: E) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::new_long(storage.alloc_ref_dropless(Err(value)));
        #[cfg(target_pointer_width = "32")]
        {
            let _ = storage;
            Self(Err(value))
        }
    }

    #[cfg(target_pointer_width = "32")]
    #[inline]
    pub fn try_get(&self) -> Result<&'a [T], E> {
        self.0
    }
}

#[cfg(target_pointer_width = "64")]
const THIN_LEN_SHIFT: u32 = 48;
#[cfg(target_pointer_width = "64")]
const THIN_ADDR_MASK: usize = (1 << THIN_LEN_SHIFT) - 1;

impl<T, E: Copy> Clone for PackedSlice<'_, T, E> {
    #[inline]
    fn clone(&self) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::from_pointer(self.pointer());
        #[cfg(target_pointer_width = "32")]
        return Self(self.0);
    }
}

/// Identity: the same pointer and length (the shared-graph overlay's "unset" test).
impl<T> PartialEq for PackedSlice<'_, T> {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(target_pointer_width = "64")]
        return self.pointer() == other.pointer();
        #[cfg(target_pointer_width = "32")]
        return std::ptr::eq(self.get(), other.get());
    }
}

impl<T> Default for PackedSlice<'_, T> {
    fn default() -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(&[], |_| &Ok(&[] as &[T]));
        #[cfg(target_pointer_width = "32")]
        return Self(Ok(&[]));
    }
}

#[cfg(target_pointer_width = "64")]
impl<'a, T, E: Copy> PackedSlice<'a, T, E> {
    const TAG: usize = if std::mem::align_of::<T>() == 1 { !THIN_ADDR_MASK } else { 1 };

    #[inline]
    fn pack(s: &'a [T], descriptor: impl FnOnce(&'a [T]) -> &'a Result<&'a [T], E>) -> Self {
        let p = std::ptr::NonNull::from(s).cast::<()>();
        if p.addr().get() <= THIN_ADDR_MASK
            && s.len() <= (u16::MAX as usize - usize::from(std::mem::align_of::<T>() == 1))
        {
            return Self::from_pointer(p.as_ptr().map_addr(|a| a | (s.len() << THIN_LEN_SHIFT)));
        }
        Self::new_long(descriptor(s))
    }

    #[cold]
    fn new_long(descriptor: &'a Result<&'a [T], E>) -> Self {
        let p = std::ptr::NonNull::from(descriptor).cast::<()>();
        assert!(p.addr().get() >> THIN_LEN_SHIFT == 0, "descriptor address above 2^48");
        Self::from_pointer(p.as_ptr().map_addr(|a| a | Self::TAG))
    }

    /// Whether the length or address required an out-of-line descriptor.
    #[inline]
    pub fn is_long(&self) -> bool {
        self.pointer().addr() & Self::TAG == Self::TAG
    }

    #[inline]
    #[expect(unsafe_code, reason = "restore a slice from its packed pointer and length")]
    pub fn try_get(&self) -> Result<&'a [T], E> {
        let pointer = self.pointer();
        let w = pointer.addr();
        if w & Self::TAG == Self::TAG {
            return self.get_long();
        }
        let p = pointer.map_addr(|a| a & THIN_ADDR_MASK);
        // SAFETY: built by `pack` from a `&'a [T]` of this length.
        Ok(unsafe { std::slice::from_raw_parts(p as *const T, w >> THIN_LEN_SHIFT) })
    }

    #[cold]
    #[expect(unsafe_code, reason = "read an overflow descriptor kept alive by the slice owner")]
    fn get_long(&self) -> Result<&'a [T], E> {
        // SAFETY: built by `new_long` from a descriptor of this exact type.
        // The storage owner keeps it live through the slice borrow.
        unsafe { *(self.pointer().map_addr(|a| a & !Self::TAG) as *const Result<&'a [T], E>) }
    }
}

impl<T: fmt::Debug> fmt::Debug for PackedSlice<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

/// Keep each atomic representation private and tied to the exact handle type.
///
/// Only a value already constructed by this module can populate its storage.
/// The cell both accepts and yields T, so its marker must be invariant in T.
#[repr(transparent)]
pub struct PointerStorage<T, A>(A, std::marker::PhantomData<T>, std::marker::PhantomData<fn(T)>);

// Raw addresses stay pointers across publication, including their provenance.
// Only compressed handles are integers. Release publishes the referent's
// initialization, Acquire observes it, and a swap performs both roles.
macro_rules! shared_pointer {
    ([$($generics:tt)*] $ty:ty, $atomic:ty, |$value:ident| $pack:expr, |$bits:ident $(, $origin:ident)?| $unpack:expr) => {
        impl $($generics)* crate::frozen::SharedValue for $ty {
            type Storage = PointerStorage<Self, $atomic>;

            #[inline]
            fn store_new(self) -> Self::Storage {
                let $value = self;
                PointerStorage(<$atomic>::new($pack), std::marker::PhantomData, std::marker::PhantomData)
            }

            #[inline]
            fn load_from(cell: &Self::Storage) -> Self {
                // Acquire observes initialization of the published referent.
                let $bits = cell.0.load(std::sync::atomic::Ordering::Acquire);
                $(let $origin = cell;)?
                $unpack
            }

            #[inline]
            fn swap_into(self, cell: &Self::Storage) -> Self {
                let $value = self;
                // Publish the new referent and acquire the one returned.
                let $bits = cell.0.swap($pack, std::sync::atomic::Ordering::AcqRel);
                $(let $origin = cell;)?
                $unpack
            }

            #[inline]
            fn store_into(self, cell: &Self::Storage) {
                let $value = self;
                // Release publishes initialization to acquiring readers.
                cell.0.store($pack, std::sync::atomic::Ordering::Release);
            }
        }
    };
}

mod header;
pub mod record;
pub use header::HeaderLink;
#[forbid(unsafe_code)]
mod link;
pub use link::TaggedLink;
#[forbid(unsafe_code)]
mod packed_pair;
pub use packed_pair::{PackedPair, PairValue};
#[forbid(unsafe_code)]
mod pair;
pub use pair::PointerPair;

#[cfg(compressed_ptrs)]
shared_pointer!([<'owner, T>] ArenaPtr<'owner, T>, std::sync::atomic::AtomicU32,
    |p| p.0.get(),
    |bits| ArenaPtr(std::num::NonZeroU32::new(bits).expect("nonzero handle"), std::marker::PhantomData)
);
#[cfg(compressed_ptrs)]
shared_pointer!([<'owner, T>] Option<ArenaPtr<'owner, T>>, std::sync::atomic::AtomicU32,
    |p| p.map_or(0, |p| p.0.get()),
    |bits| std::num::NonZeroU32::new(bits).map(|p| ArenaPtr(p, std::marker::PhantomData))
);

#[cfg(not(compressed_ptrs))]
mod plain;

#[cfg(target_pointer_width = "64")]
shared_pointer!([<'a>] PackedText<'a>, std::sync::atomic::AtomicPtr<()>,
    |s| s.0.0.into_inner(),
    |ptr| PackedText(PackedSlice::from_pointer(ptr))
);
#[cfg(target_pointer_width = "64")]
shared_pointer!([<'a,T>] PackedSlice<'a,T>, std::sync::atomic::AtomicPtr<()>,
    |s| s.0.into_inner(),
    |ptr| PackedSlice::from_pointer(ptr)
);
#[cfg(target_pointer_width = "64")]
shared_pointer!([<'a,T>] Option<PackedSlice<'a,T>>, std::sync::atomic::AtomicPtr<()>,
    |s| s.map_or(std::ptr::null_mut(), |s| s.0.into_inner()),
    |ptr| std::ptr::NonNull::new(ptr).map(|p| PackedSlice::from_pointer(p.as_ptr()))
);

// A 32-bit slice has two words. Keep the pointer and length together.
#[cfg(target_pointer_width = "32")]
impl crate::frozen::SharedValue for PackedText<'_> {
    crate::shared_fallback!(@clone);
}

#[cfg(target_pointer_width = "32")]
impl<'a, T> crate::frozen::SharedValue for PackedSlice<'a, T> {
    crate::shared_fallback!(@clone);
}
#[cfg(target_pointer_width = "32")]
impl<'a, T> crate::frozen::SharedValue for Option<PackedSlice<'a, T>> {
    crate::shared_fallback!(@clone);
}

/// A shared slice cell occupying one word on 64-bit targets.
/// Reads preserve the borrowed pointer and length for the graph lifetime.
pub struct ThinSliceCell<'db, T: 'db>(crate::SharedCell<ThinSlice<'db, T>>);

impl<'db, T> ThinSliceCell<'db, T> {
    #[inline]
    pub fn new(db: &'db crate::arena::GraphArena<impl Sized>, s: &'db [T]) -> Self {
        ThinSliceCell(crate::SharedCell::new(ThinSlice::new(db, s)))
    }
    #[inline]
    pub fn get(&self) -> &'db [T] {
        self.0.get().get()
    }
    #[inline]
    pub fn set(&self, db: &'db crate::arena::GraphArena<impl Sized>, s: &'db [T]) {
        self.0.set(ThinSlice::new(db, s));
    }
}

impl<T> Default for ThinSliceCell<'_, T> {
    fn default() -> Self {
        ThinSliceCell(crate::SharedCell::new(ThinSlice::default()))
    }
}

/// An optional shared slice for Go slices whose nil differs from empty.
/// On 64-bit targets the shared cell reserves a null word for `None`.
pub struct OptionThinSliceCell<'db, T: 'db>(crate::SharedCell<Option<ThinSlice<'db, T>>>);

impl<'db, T> OptionThinSliceCell<'db, T> {
    #[inline]
    pub fn get(&self) -> Option<&'db [T]> {
        self.0.get().as_ref().map(ThinSlice::get)
    }
    #[inline]
    pub fn set(&self, db: &'db crate::arena::GraphArena<impl Sized>, s: Option<&'db [T]>) {
        self.0.set(s.map(|s| ThinSlice::new(db, s)));
    }
}

impl<T> Default for OptionThinSliceCell<'_, T> {
    fn default() -> Self {
        OptionThinSliceCell(crate::SharedCell::new(None))
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<ThinSliceCell<'static, u16>>() == 8
        && std::mem::size_of::<OptionThinSliceCell<'static, u16>>() == 8
);

/// Keep ordinary slices as references. Inference lists store a single
/// word on 64-bit targets, with the same checked overflow path as type lists.
pub type SliceCell<'db, T> = std::cell::Cell<&'db [T]>;
pub type OptionSliceCell<'db, T> = std::cell::Cell<Option<&'db [T]>>;
pub type PSliceCell<'db, T> = ThinSliceCell<'db, T>;

/// Copies a slice into the arena. Use for Go slices that are stored in long-lived objects.
#[inline]
pub fn alloc_slice<'db, T: Copy>(
    db: &'db crate::arena::GraphArena<impl Sized>,
    items: &[T],
) -> &'db [T] {
    db.local().alloc_slice(items)
}

/// Copy a vector into the graph without registering a destructor.
#[inline]
pub fn alloc_vec<'db, T: Copy + 'db>(
    db: &'db crate::arena::GraphArena<impl Sized>,
    items: Vec<T>,
) -> &'db [T] {
    db.local().alloc_vec_dropless(items)
}

/// Copies a string into the arena.
#[inline]
pub fn alloc_str<'db>(db: &'db crate::arena::GraphArena<impl Sized>, s: &str) -> &'db str {
    db.local().alloc_str(s)
}

/// Return a graph borrow for a record that needs no handle or destructor.
#[inline]
pub fn alloc<'db, T: Send + 'db>(
    db: &'db crate::arena::GraphArena<impl Sized>,
    value: T,
) -> &'db T {
    db.local().alloc_ref_dropless(value)
}

/// Bytes in the active region or the thread's own arena. An idle thread
/// reports zero without taking a spare arena away from another worker.
pub fn arena_used_bytes() -> usize {
    if let Some(region) = arena::current_region() {
        return region.used_bytes();
    }
    ARENA.get().map_or(0, |thread| thread.inspect(arena::Arena::used_bytes))
}

/// Compressed pointers: (bytes of the reserved range handed out as chunks now, how far into it chunks were ever
/// carved). `None` with plain pointers.
#[cfg_attr(
    compressed_ptrs,
    expect(
        clippy::unnecessary_wraps,
        reason = "Plain-pointer builds have no compressed reservation and return None through the same API."
    )
)]
pub fn reserve_stats() -> Option<(usize, usize)> {
    #[cfg(compressed_ptrs)]
    return Some((crate::reserve::reserved_in_use(), crate::reserve::reserved_high_water()));
    #[cfg(not(compressed_ptrs))]
    None
}

/// Checks that only the owner mutates shared arena objects.
///
/// Debug aid for the threading contract (checked builds only, opt-in with `TSRS_CHECK_SHARED=1`):
/// Each file publishes its own parse and bind allocations. The permanent
/// thread arenas use a separate snapshot between binding and checking.
///
/// Release builds without `checked-cells` compile both to nothing.
pub mod shared_check {
    use crate::arena::ThreadArena;
    use std::sync::{Mutex, OnceLock, RwLock};

    static ARENAS: Mutex<Vec<&'static ThreadArena>> = Mutex::new(Vec::new());
    static FROZEN: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());

    #[cfg(any(debug_assertions, feature = "checked-cells"))]
    pub(super) fn register(arena: &'static ThreadArena) {
        ARENAS.lock().unwrap().push(arena);
    }

    #[inline]
    pub fn enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();

        if !cfg!(any(debug_assertions, feature = "checked-cells")) {
            return false;
        }
        *ENABLED.get_or_init(|| std::env::var("TSRS_CHECK_SHARED").is_ok_and(|v| v == "1"))
    }

    /// Reset the permanent arenas' snapshot. Bound files remain published.
    pub fn thaw() {
        FROZEN.write().unwrap().clear();
    }

    /// Snapshot the permanent thread arenas between binding and checking.
    pub fn freeze_shared_objects() {
        if !enabled() {
            return;
        }
        let mut ranges = Vec::new();
        ranges.extend(
            ARENAS
                .lock()
                .unwrap()
                .iter()
                .flat_map(|arena| arena.inspect(crate::arena::Arena::used_ranges))
                .map(|(ptr, len)| (ptr, ptr + len)),
        );
        ranges.sort_unstable();
        *FROZEN.write().unwrap() = ranges;
    }

    #[inline]
    pub(crate) fn assert_not_shared<T: ?Sized>(object: &T, what: &str) {
        if !enabled() {
            return;
        }
        let addr = std::ptr::from_ref::<T>(object).cast::<()>() as usize;
        #[cfg(any(debug_assertions, feature = "checked-cells"))]
        assert!(
            !crate::arena::in_bound_file(addr),
            "write to shared {what} at {addr:#x} after binding (threading contract, docs/PORTING.md)"
        );
        let frozen = FROZEN.read().unwrap();
        let i = frozen.partition_point(|&(start, _)| start <= addr);
        assert!(
            !(i > 0 && addr < frozen[i - 1].1),
            "write to shared {what} at {addr:#x} after binding (threading contract, docs/PORTING.md)"
        );
    }
}
