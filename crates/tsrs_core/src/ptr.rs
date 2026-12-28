//! Borrowed arena handles and Go-style heap pointers for the port.
//!
//! The direct allocator ties every copy of an `ArenaPtr` to the region it borrows.
//! The older P alias still relies on external ownership for thread-selected allocations.
//!
//! The Go compiler is a graph of long-lived, mutually referencing, identity-compared
//! heap objects (nodes, symbols, types, links). `P<T>` is a copyable handle.
//! A reference obtained with `get` borrows the handle. The handle itself does
//! not pin storage. Its owner must retain the allocation while it is reachable.
//! Equality, hashing and ordering are by identity, like Go pointers. With compressed pointers (the default on
//! unix, `cfg(compressed_ptrs)`) a `P<T>` is a 32-bit handle: the value's offset in 8-byte units from the one
//! reserved range every arena allocates from (`reserve`). Handles are position independent: nothing that stores a
//! `P` (or its `to_bits` / `key`) stores an address.
//!
//! Sharing a handle between threads requires the referent to implement Sync.
//! Fields of shared arena objects use checked cells for interior mutation.

use crate::arena::{self, Arena};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;

thread_local! {
    /// The thread's own arena, set on first use (`own_arena`) and cleared by `release_own_arena`.
    static ARENA: std::cell::Cell<Option<&'static Arena>> = const { std::cell::Cell::new(None) };
}

/// The thread's scope stack has been cleared. Even forgotten guards no
/// longer name this arena, so the next worker may take it over.
pub(crate) fn release_at_exit() {
    if let Some(a) = ARENA.take() {
        arena::give_spare_arena(a);
    }
}

fn new_thread_arena() -> &'static Arena {
    let arena: &'static Arena = Box::leak(Box::new(Arena::new()));
    #[cfg(any(debug_assertions, feature = "checked-cells"))]
    shared_check::register(arena);
    crate::memsplit::register_arena(arena);
    arena
}

/// The current thread's own arena (never freed): on first use, an arena that a thread done allocating gave back
/// (`release_own_arena`), else a new one.
pub(crate) fn own_arena() -> &'static Arena {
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
/// allocating (a checker thread at the end of its task, a parse worker once the program is loaded).
///
/// That thread continues in the arena's current chunk, whose unused end is resident when the chunk has
/// transparent huge pages (the partly used 2 MiB block under the finger), instead of starting a chunk of its
/// own (notes/mem-linux-residency-32.md). The arena's objects stay where they are; the next owner only
/// allocates below the finger and can take the arena's typed reuse tokens. An allocation on this thread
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

#[cold]
#[inline(never)]
fn init_current() -> &'static Arena {
    let a = own_arena();
    arena::CURRENT.with(|c| c.set(a));
    a
}

/// The current allocation target: a region entered on this thread (`arena::Region::enter`), else the thread's own
/// arena. A region is not `'static`, but it outlives every allocation made while it is entered by contract (see
/// `arena`), like the thread arena outlives everything.
#[inline]
fn with_arena<R>(f: impl FnOnce(&'static Arena) -> R) -> R {
    let p = arena::CURRENT.with(std::cell::Cell::get);
    let a = if p.is_null() {
        init_current()
    } else {
        // SAFETY: non-null `CURRENT` is the thread arena or a region kept alive by the entered scope.
        unsafe { &*p }
    };
    f(a)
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
    let addr = std::ptr::from_ref(owner).addr();
    with_arena(|a| a.is_region() && !a.owns(addr)).then(|| arena::enter_outer_owner(addr))
}

/// Save a typed reuse token in the active allocator. A private token type
/// prevents unrelated callers from populating or reading the same bin.
/// The object stays initialized and registered for destruction.
#[inline]
pub fn keep_for_reuse<T: Copy + Send + 'static>(class: u8, value: T) {
    with_arena(|a| a.keep(class, value, None));
}

/// Take one token from the same allocator, type and class.
#[inline]
pub fn take_for_reuse<T: Copy + Send + 'static>(class: u8) -> Option<T> {
    with_arena(|a| a.reuse(class, None))
}

impl<T: Copy + Send + 'static> arena::ReuseCache<T> {
    /// Return a token only if its live object belongs to the active arena.
    #[inline]
    pub fn keep_local<U>(&self, class: u8, object: P<U>, token: T) {
        with_arena(|arena| {
            if arena.owns(object.addr()) {
                arena.keep(class, token, Some(self));
            }
        });
    }

    /// Take a token from the active arena's bin, shared with `take_for_reuse`.
    #[inline]
    pub fn take(&self, class: u8) -> Option<T> {
        with_arena(|arena| arena.reuse(class, Some(self)))
    }
}

/// The thread's scratch region (`arena::Region::enter_scratch`) if one is entered, else the current target
/// (`with_arena`).
#[inline]
fn with_scratch_arena<R>(f: impl FnOnce(&'static Arena) -> R) -> R {
    let s = arena::scratch_arena();
    if s.is_null() {
        return with_arena(f);
    }
    // SAFETY: the scratch region is kept alive (and locked by this thread) by its entered `ScratchScope`.
    f(unsafe { &*s })
}

/// The arena value `offset` bytes from `r`, in the same arena allocation: a node's or a type's data struct
/// after its header, the header before it, or (offset 0) the struct whose first field `r` is.
///
/// A reference's provenance covers only its referent (`&Node` the 24-byte header), so a pointer stepped from
/// it to a neighbour is out of bounds under Stacked Borrows; the address is rebuilt with the provenance the
/// arena exposed for the whole chunk (`Arena::new_chunk_at`).
///
/// # Safety
/// `r` must be an arena value, and a `U` must live at `offset` bytes from it in the same allocation
/// throughout this borrow.
#[inline]
pub unsafe fn arena_neighbor<T: ?Sized, U>(r: &T, offset: isize) -> &U {
    // SAFETY: the address is in an arena chunk, whose provenance was exposed, and holds a live `U` (this function's
    // contract).
    unsafe {
        &*std::ptr::with_exposed_provenance::<U>(
            std::ptr::from_ref(r).addr().wrapping_add_signed(offset),
        )
    }
}

/// A handle borrowing its allocation's owner. Copies carry the same lifetime.
/// The representation retains pointer provenance on plain-pointer targets.
#[cfg(not(compressed_ptrs))]
#[repr(transparent)]
pub struct ArenaPtr<'owner, T: ?Sized>(std::ptr::NonNull<T>, std::marker::PhantomData<&'owner T>);

/// Handle of an arena value: its offset from `reserve::base()` in 8-byte units (notes/mem-pointer-compression.md).
/// Never 0; `Option<P<T>>` is 4 bytes too.
#[cfg(compressed_ptrs)]
#[repr(transparent)]
pub struct ArenaPtr<'owner, T: ?Sized>(std::num::NonZeroU32, std::marker::PhantomData<&'owner T>);

/// The existing compiler graph still selects its owner through the thread's
/// allocation target. Its callers must keep that target alive for all uses.
///
/// New region clients use the lifetime returned by `Region::allocator`.
pub type P<T> = ArenaPtr<'static, T>;

/// The allocation behind `P::new_with_data`. Its header starts at the block
/// address. The public payload field lets callers compute its aligned offset.
#[repr(C)]
pub struct WithHeader<H, D> {
    pub node: H,
    pub data: D,
}

impl<H, D> P<WithHeader<H, D>> {
    #[inline]
    fn header_handle(self) -> P<H> {
        const { assert!(std::mem::offset_of!(WithHeader<H,D>, node) == 0) };
        #[cfg(compressed_ptrs)]
        let ptr = self.0;
        #[cfg(not(compressed_ptrs))]
        let ptr = self.0.cast::<H>();
        ArenaPtr(ptr, std::marker::PhantomData)
    }
}

impl<T: Send> P<T> {
    /// Allocates in the current region, falling back to the thread arena.
    /// A region registers destructors and may be reclaimed while handles
    /// still exist. Keep its owner alive for every use of the result.
    #[inline]
    pub fn new(value: T) -> P<T> {
        with_arena(|a| ArenaPtr::from_allocation(a.allocate(value)))
    }

    /// Allocate and register the whole record for destruction, exposing only its header.
    #[inline]
    pub fn new_with_data<D: Send + Sync + 'static>(header: T, data: D) -> P<T> {
        Self::new_with_data_in(false, header, data)
    }

    /// Allocate the header and payload together on the selected target.
    #[inline]
    pub fn new_with_data_in<D: Send + Sync + 'static>(scratch: bool, header: T, data: D) -> P<T> {
        P::new_in(scratch, WithHeader { node: header, data }).header_handle()
    }

    /// Publish both typed handles from the original allocation. Only whole
    /// eight-byte units can be addressed with compressed pointers.
    #[inline]
    pub fn new_with_data_handles<D: Send + Sync + 'static>(
        scratch: bool,
        header: T,
        data: D,
    ) -> (P<T>, P<D>) {
        const {
            assert!(std::mem::size_of::<D>() != 0);
            assert!(
                !cfg!(compressed_ptrs)
                    || std::mem::offset_of!(WithHeader<T, D>, data).is_multiple_of(8)
            );
        }
        let block = P::new_in(scratch, WithHeader { node: header, data });
        // Derive the payload handle from the live block and its concrete
        // layout, before the factory publishes either handle.
        #[cfg(compressed_ptrs)]
        let ptr = block
            .0
            .checked_add(
                u32::try_from(
                    std::mem::offset_of!(WithHeader<T, D>, data) >> crate::reserve::UNIT_SHIFT,
                )
                .expect("header exceeds the arena reservation"),
            )
            .expect("payload outside the arena reservation");
        #[cfg(not(compressed_ptrs))]
        let ptr = std::ptr::NonNull::from_ref(&block.data);
        let payload = ArenaPtr(ptr, std::marker::PhantomData);
        (block.header_handle(), payload)
    }

    /// `P::new` in the thread's scratch region if one is entered (`arena::Region::enter_scratch`), even while escaped
    /// from it: for values known to die with the scratch region (a node builder call's state, emit's nodes).
    #[inline]
    pub fn new_scratch(value: T) -> P<T> {
        with_scratch_arena(|a| ArenaPtr::from_allocation(a.allocate(value)))
    }

    /// `P::new` or `P::new_scratch`.
    #[inline]
    pub fn new_in(scratch: bool, value: T) -> P<T> {
        if scratch { P::new_scratch(value) } else { P::new(value) }
    }
}

impl<'owner, T> ArenaPtr<'owner, T> {
    /// Only the arena can produce this aligned allocation.
    #[inline]
    #[cfg_attr(
        compressed_ptrs,
        expect(
            clippy::verbose_bit_mask,
            reason = "the mask directly documents the arena's 8-byte alignment invariant"
        )
    )]
    pub(crate) fn from_allocation(block: arena::Allocation<'owner, T>) -> Self {
        let r = block.get();
        #[cfg(compressed_ptrs)]
        {
            let off = std::ptr::from_ref::<T>(r).addr().wrapping_sub(crate::reserve::base().addr());
            debug_assert!(
                off < crate::reserve::RESERVE && off & 7 == 0 && off != 0,
                "arena allocation outside the reservation"
            );
            // SAFETY: Allocation is constructed by Arena::write_value with p_layout alignment.
            // The reserved range excludes the first granule from allocation.
            ArenaPtr(
                unsafe {
                    std::num::NonZeroU32::new_unchecked((off >> crate::reserve::UNIT_SHIFT) as u32)
                },
                std::marker::PhantomData,
            )
        }
        #[cfg(not(compressed_ptrs))]
        ArenaPtr(std::ptr::NonNull::from_ref(r), std::marker::PhantomData)
    }
}

impl<T> P<T> {
    /// A pointer to an arena object (`P::get` of a live `P`, an object made with `alloc`, or a view of one that
    /// starts 8-aligned inside it). In compressed mode this is checked: anything outside the arena range (a static,
    /// a heap object) or not 8-aligned panics.
    #[inline]
    #[cfg(compressed_ptrs)]
    #[track_caller]
    pub fn from_static(r: &'static T) -> P<T> {
        match Self::try_from_static(r) {
            Some(p) => p,
            None => {
                from_static_failed(std::any::type_name::<T>(), std::ptr::from_ref::<T>(r).addr())
            }
        }
    }

    /// Like `from_static`, returning `None` when a compressed handle cannot represent the address.
    #[inline]
    #[cfg(compressed_ptrs)]
    pub fn try_from_static(r: &'static T) -> Option<P<T>> {
        let off = std::ptr::from_ref::<T>(r).addr().wrapping_sub(crate::reserve::base().addr());
        if !(crate::reserve::RESERVE_START..crate::reserve::RESERVE).contains(&off) || off & 7 != 0
        {
            return None;
        }
        Some(ArenaPtr(
            std::num::NonZeroU32::new((off >> crate::reserve::UNIT_SHIFT) as u32)?,
            std::marker::PhantomData,
        ))
    }
}

#[cfg(compressed_ptrs)]
#[cold]
#[inline(never)]
#[track_caller]
fn from_static_failed(ty: &str, addr: usize) -> ! {
    panic!(
        "P::<{ty}>::from_static({addr:#x}): not an 8-aligned object in the arena range (compressed pointers)"
    )
}

#[cfg(not(compressed_ptrs))]
impl<T: ?Sized> P<T> {
    #[inline]
    pub const fn from_static(r: &'static T) -> P<T> {
        ArenaPtr(std::ptr::NonNull::from_ref(r), std::marker::PhantomData)
    }

    /// Plain pointers can represent any static reference.
    #[inline]
    #[expect(clippy::unnecessary_wraps, reason = "matches the fallible compressed handle API")]
    pub const fn try_from_static(r: &'static T) -> Option<P<T>> {
        Some(Self::from_static(r))
    }
}

#[cfg(not(compressed_ptrs))]
impl<T: ?Sized> ArenaPtr<'_, T> {
    /// Borrow the value through this handle.
    #[inline]
    pub fn get(&self) -> &T {
        // SAFETY: the arena must keep its value alive throughout the borrow.
        unsafe { &*self.0.as_ptr() }
    }

    #[inline]
    pub fn addr(self) -> usize {
        self.0.as_ptr().cast::<()>() as usize
    }

    /// Position-independent bits for packed words: the address here, the offset from the arena base in compressed
    /// mode. 8-aligned when `T` is (always with compressed pointers, where `p_layout` pads every target to 8), and below
    /// 2^48 (user-space addresses are below 2^48 on every supported platform), so callers may keep tags in the low 3
    /// bits of 8-aligned types and in the high 16 bits.
    #[inline]
    pub fn to_bits(self) -> usize {
        self.0.as_ptr().cast::<()>().expose_provenance()
    }
}

#[cfg(compressed_ptrs)]
impl<T: ?Sized> ArenaPtr<'_, T> {
    /// Borrow the value through this handle.
    #[inline]
    pub fn get(&self) -> &T
    where
        T: Sized,
    {
        // SAFETY: a handle is the offset of a live arena object from the base of the reservation it lives in.
        unsafe {
            if crate::reserve::BASE_ADDR == 0 {
                &*std::ptr::with_exposed_provenance::<T>(
                    (self.0.get() as usize) << crate::reserve::UNIT_SHIFT,
                )
            } else {
                &*crate::reserve::base()
                    .add((self.0.get() as usize) << crate::reserve::UNIT_SHIFT)
                    .cast::<T>()
            }
        }
    }

    /// The object's address.
    #[inline]
    pub fn addr(self) -> usize {
        crate::reserve::base().addr() + ((self.0.get() as usize) << crate::reserve::UNIT_SHIFT)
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
        return self.0.as_ptr().cast::<()>().addr();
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

// SAFETY: a plain handle permits shared access to T, just like &T.
// Compressed handles derive these bounds from PhantomData<&T>.
#[cfg(not(compressed_ptrs))]
unsafe impl<T: ?Sized + Sync> Send for ArenaPtr<'_, T> {}
// SAFETY: the same shared access bound as for Send.
#[cfg(not(compressed_ptrs))]
unsafe impl<T: ?Sized + Sync> Sync for ArenaPtr<'_, T> {}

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

pub type PackedStr = PackedText<'static>;
pub type ThinSlice<T> = PackedSlice<'static, T>;

/// A static input can outlive any active region. Only the overflow
/// descriptor needs a permanent home. The thread arena never reclaims it.
#[cfg(target_pointer_width = "64")]
#[cold]
fn permanent_descriptor<T: Copy + 'static>(value: T) -> &'static T {
    &own_arena().alloc_slice_copy(std::slice::from_ref(&value))[0]
}

/// An immutable string borrow in eight bytes. On 64-bit targets the upper
/// 16 bits store the length, or a marker for an out-of-line descriptor.
#[derive(Clone, Copy)]
#[cfg(target_pointer_width = "64")]
pub struct PackedText<'a>(std::ptr::NonNull<u8>, std::marker::PhantomData<&'a str>);

/// A string borrow already fits in eight bytes on 32-bit targets.
#[derive(Clone, Copy)]
#[cfg(target_pointer_width = "32")]
pub struct PackedText<'a>(&'a str);

impl PackedStr {
    #[inline]
    pub fn new(text: &'static str) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(text, permanent_descriptor);
        #[cfg(target_pointer_width = "32")]
        return Self(text);
    }
}

impl<'a> PackedText<'a> {
    /// Borrow the input bytes. Store an overflow descriptor with the graph.
    #[inline]
    pub fn new_in<T>(storage: &'a arena::RecordArena<T>, text: &'a str) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(text, |s| &storage.alloc_slice(std::slice::from_ref(&s))[0]);
        #[cfg(target_pointer_width = "32")]
        {
            let _ = storage;
            Self(text)
        }
    }

    #[cfg(target_pointer_width = "32")]
    #[inline]
    pub fn as_str(self) -> &'a str {
        self.0
    }
}

#[cfg(target_pointer_width = "64")]
const PACKED_STR_LEN_SHIFT: u32 = 48;
#[cfg(target_pointer_width = "64")]
const PACKED_STR_LONG: usize = u16::MAX as usize;

#[cfg(target_pointer_width = "64")]
impl<'a> PackedText<'a> {
    #[inline]
    fn pack(s: &'a str, descriptor: impl FnOnce(&'a str) -> &'a &'a str) -> Self {
        let p = std::ptr::NonNull::from(s).cast::<u8>();
        if s.len() < PACKED_STR_LONG && p.addr().get() >> PACKED_STR_LEN_SHIFT == 0 {
            return Self(
                p.map_addr(|a| a | (s.len() << PACKED_STR_LEN_SHIFT)),
                std::marker::PhantomData,
            );
        }
        Self::new_long(descriptor(s))
    }

    #[cold]
    fn new_long(descriptor: &'a &'a str) -> Self {
        let p = std::ptr::NonNull::from(descriptor).cast::<u8>();
        assert!(p.addr().get() >> PACKED_STR_LEN_SHIFT == 0, "descriptor address above 2^48");
        Self(
            p.map_addr(|a| a | (PACKED_STR_LONG << PACKED_STR_LEN_SHIFT)),
            std::marker::PhantomData,
        )
    }

    #[inline]
    #[expect(
        clippy::disallowed_methods,
        reason = "from_utf8 here: +5% instructions, one checker (notes/lint-paydown-compiler.md)"
    )]
    pub fn as_str(self) -> &'a str {
        let len = self.0.addr().get() >> PACKED_STR_LEN_SHIFT;
        let p = self.0.as_ptr().map_addr(|a| a & ((1 << PACKED_STR_LEN_SHIFT) - 1));
        // SAFETY: pack encodes a valid string slice. Only new_long writes the reserved length,
        // in which case the pointer addresses the aligned descriptor of that slice.
        unsafe {
            if len == PACKED_STR_LONG {
                return p.cast::<&'a str>().read_unaligned();
            }
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(p, len))
        }
    }
}

#[cfg(target_pointer_width = "64")]
// SAFETY: a `PackedText` represents a shared string (immutable bytes), which is `Send`.
unsafe impl Send for PackedText<'_> {}
#[cfg(target_pointer_width = "64")]
// SAFETY: a shared string is Sync.
unsafe impl Sync for PackedText<'_> {}

impl fmt::Debug for PackedText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}

/// A slice borrow in eight bytes. The 64-bit representation stores the
/// length above the address, using the low bit for overflow descriptors.
/// Both forms preserve the original slice's pointer and length.
#[cfg(target_pointer_width = "64")]
pub struct PackedSlice<'a, T>(std::ptr::NonNull<()>, std::marker::PhantomData<&'a [T]>);

/// A slice already fits in eight bytes on 32-bit targets.
#[cfg(target_pointer_width = "32")]
pub struct PackedSlice<'a, T>(&'a [T]);

impl<T> ThinSlice<T> {
    #[inline]
    pub fn new(items: &'static [T]) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(items, permanent_descriptor);
        #[cfg(target_pointer_width = "32")]
        return Self(items);
    }
}

impl<'a, T> PackedSlice<'a, T> {
    /// Borrow the input elements. Store an overflow descriptor with the graph.
    #[inline]
    pub fn new_in<U>(storage: &'a arena::RecordArena<U>, items: &'a [T]) -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(items, |s| &storage.alloc_slice(std::slice::from_ref(&s))[0]);
        #[cfg(target_pointer_width = "32")]
        {
            let _ = storage;
            Self(items)
        }
    }

    #[cfg(target_pointer_width = "32")]
    #[inline]
    pub fn get(self) -> &'a [T] {
        self.0
    }
}

#[cfg(target_pointer_width = "64")]
const THIN_LEN_SHIFT: u32 = 48;
#[cfg(target_pointer_width = "64")]
const THIN_ADDR_MASK: usize = (1 << THIN_LEN_SHIFT) - 1;
#[cfg(target_pointer_width = "64")]
const THIN_LONG_TAG: usize = 1;

impl<T> Clone for PackedSlice<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for PackedSlice<'_, T> {}

/// Identity: the same pointer and length (the shared-graph overlay's "unset" test).
impl<T> PartialEq for PackedSlice<'_, T> {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(target_pointer_width = "64")]
        return self.0 == other.0;
        #[cfg(target_pointer_width = "32")]
        return std::ptr::eq(self.0, other.0);
    }
}

impl<T> Default for PackedSlice<'_, T> {
    fn default() -> Self {
        #[cfg(target_pointer_width = "64")]
        return Self::pack(&[], |_| &(&[] as &[T]));
        #[cfg(target_pointer_width = "32")]
        return Self(&[]);
    }
}

#[cfg(target_pointer_width = "64")]
impl<'a, T> PackedSlice<'a, T> {
    const ALIGNED: () =
        assert!(std::mem::align_of::<T>() >= 2, "ThinSlice needs bit 0 of the data pointer");

    #[inline]
    fn pack(s: &'a [T], descriptor: impl FnOnce(&'a [T]) -> &'a &'a [T]) -> Self {
        let () = Self::ALIGNED;
        let p = std::ptr::NonNull::from(s).cast::<()>();
        if (p.addr().get() >> THIN_LEN_SHIFT) | (s.len() >> (usize::BITS - THIN_LEN_SHIFT)) == 0 {
            return Self(p.map_addr(|a| a | (s.len() << THIN_LEN_SHIFT)), std::marker::PhantomData);
        }
        Self::new_long(descriptor(s))
    }

    #[cold]
    fn new_long(descriptor: &'a &'a [T]) -> Self {
        let p = std::ptr::NonNull::from(descriptor).cast::<()>();
        assert!(p.addr().get() >> THIN_LEN_SHIFT == 0, "descriptor address above 2^48");
        Self(p.map_addr(|a| a | THIN_LONG_TAG), std::marker::PhantomData)
    }

    /// Whether the length or address required an out-of-line descriptor.
    #[inline]
    pub fn is_long(self) -> bool {
        self.0.addr().get() & THIN_LONG_TAG != 0
    }

    #[inline]
    pub fn get(self) -> &'a [T] {
        let w = self.0.addr().get();
        if w & THIN_LONG_TAG != 0 {
            return self.get_long();
        }
        let p = self.0.as_ptr().map_addr(|a| a & THIN_ADDR_MASK);
        // SAFETY: built by `pack` from a `&'a [T]` of this length.
        unsafe { std::slice::from_raw_parts(p as *const T, w >> THIN_LEN_SHIFT) }
    }

    #[cold]
    fn get_long(self) -> &'a [T] {
        // SAFETY: built by `new_long`: a tagged pointer to the `&'a [T]` itself.
        unsafe { *(self.0.as_ptr().map_addr(|a| a & !THIN_LONG_TAG) as *const &'a [T]) }
    }
}

#[cfg(target_pointer_width = "64")]
// SAFETY: the represented shared slice is Send when T is Sync.
unsafe impl<T: Sync> Send for PackedSlice<'_, T> {}
#[cfg(target_pointer_width = "64")]
// SAFETY: the represented shared slice is Sync when T is Sync.
unsafe impl<T: Sync> Sync for PackedSlice<'_, T> {}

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
    ([$($generics:tt)*] $ty:ty, $atomic:ty, |$value:ident| $pack:expr, |$bits:ident| $unpack:expr) => {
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
                $unpack
            }

            #[inline]
            fn swap_into(self, cell: &Self::Storage) -> Self {
                let $value = self;
                // Publish the new referent and acquire the one returned.
                let $bits = cell.0.swap($pack, std::sync::atomic::Ordering::AcqRel);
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
pub use header::HeaderLink;
#[forbid(unsafe_code)]
mod link;
pub use link::TaggedLink;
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
shared_pointer!([<'owner, T>] ArenaPtr<'owner, T>, std::sync::atomic::AtomicPtr<T>,
    |p| p.0.as_ptr(),
    |ptr| ArenaPtr(std::ptr::NonNull::new(ptr).expect("nonnull handle"), std::marker::PhantomData)
);
#[cfg(not(compressed_ptrs))]
shared_pointer!([<'owner, T>] Option<ArenaPtr<'owner, T>>, std::sync::atomic::AtomicPtr<T>,
    |p| p.map_or(std::ptr::null_mut(), |p| p.0.as_ptr()),
    |ptr| std::ptr::NonNull::new(ptr).map(|p| ArenaPtr(p, std::marker::PhantomData))
);

#[cfg(target_pointer_width = "64")]
shared_pointer!([<'a>] PackedText<'a>, std::sync::atomic::AtomicPtr<u8>,
    |s| s.0.as_ptr(),
    |ptr| PackedText(std::ptr::NonNull::new(ptr).expect("nonnull string"),std::marker::PhantomData)
);
#[cfg(target_pointer_width = "64")]
shared_pointer!([<'a,T>] PackedSlice<'a,T>, std::sync::atomic::AtomicPtr<()>,
    |s| s.0.as_ptr(),
    |ptr| PackedSlice(std::ptr::NonNull::new(ptr).expect("nonnull slice"), std::marker::PhantomData)
);
#[cfg(target_pointer_width = "64")]
shared_pointer!([<'a,T>] Option<PackedSlice<'a,T>>, std::sync::atomic::AtomicPtr<()>,
    |s| s.map_or(std::ptr::null_mut(), |s| s.0.as_ptr()),
    |ptr| std::ptr::NonNull::new(ptr).map(|p| PackedSlice(p, std::marker::PhantomData))
);

// A 32-bit slice has two words. Keep the pointer and length together.
#[cfg(target_pointer_width = "32")]
impl crate::frozen::SharedValue for PackedText<'_> {
    crate::shared_fallback!(@body);
}

#[cfg(target_pointer_width = "32")]
impl<'a, T> crate::frozen::SharedValue for PackedSlice<'a, T> {
    crate::shared_fallback!(@body);
}
#[cfg(target_pointer_width = "32")]
impl<'a, T> crate::frozen::SharedValue for Option<PackedSlice<'a, T>> {
    crate::shared_fallback!(@body);
}

/// A `Cell<&'static [T]>` in one word on 64-bit targets (a `ThinSlice`). `get` returns exactly the slice last `set` (same pointer and
/// length).
pub struct ThinSliceCell<T: 'static>(crate::SharedCell<ThinSlice<T>>);

impl<T> ThinSliceCell<T> {
    #[inline]
    pub fn new(s: &'static [T]) -> Self {
        ThinSliceCell(crate::SharedCell::new(ThinSlice::new(s)))
    }
    #[inline]
    pub fn get(&self) -> &'static [T] {
        self.0.get().get()
    }
    #[inline]
    pub fn set(&self, s: &'static [T]) {
        self.0.set(ThinSlice::new(s));
    }
}

impl<T> Default for ThinSliceCell<T> {
    fn default() -> Self {
        ThinSliceCell::new(&[])
    }
}

/// A `Cell<Option<&'static [T]>>` in one word, like `ThinSliceCell` (for Go slices whose nil differs from empty).
pub struct OptionThinSliceCell<T: 'static>(crate::SharedCell<Option<ThinSlice<T>>>);

impl<T> OptionThinSliceCell<T> {
    #[inline]
    fn new(s: Option<&'static [T]>) -> Self {
        OptionThinSliceCell(crate::SharedCell::new(s.map(ThinSlice::new)))
    }
    #[inline]
    pub fn get(&self) -> Option<&'static [T]> {
        self.0.get().map(ThinSlice::get)
    }
    #[inline]
    pub fn set(&self, s: Option<&'static [T]>) {
        self.0.set(s.map(ThinSlice::new));
    }
}

impl<T> Default for OptionThinSliceCell<T> {
    fn default() -> Self {
        OptionThinSliceCell::new(None)
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<ThinSliceCell<u16>>() == 8
        && std::mem::size_of::<OptionThinSliceCell<u16>>() == 8
);

/// Keep ordinary slices as references. Inference lists store a single
/// word on 64-bit targets, with the same checked overflow path as type lists.
pub type SliceCell<T> = std::cell::Cell<&'static [T]>;
pub type OptionSliceCell<T> = std::cell::Cell<Option<&'static [T]>>;
pub type PSliceCell<T> = ThinSliceCell<T>;

/// Copies a slice into the arena. Use for Go slices that are stored in long-lived objects.
#[inline]
pub fn alloc_slice<T: Copy>(items: &[T]) -> &'static [T] {
    if items.is_empty() {
        return &[];
    }
    let s: &'static [T] = with_arena(|a| a.alloc_slice_copy(items));
    s
}

/// `alloc_slice` in the thread's scratch region if one is entered (see `P::new_scratch`), else like `alloc_slice`.
#[inline]
pub fn alloc_slice_scratch<T: Copy>(items: &[T]) -> &'static [T] {
    if items.is_empty() {
        return &[];
    }
    let s: &'static [T] = with_scratch_arena(|a| a.alloc_slice_copy(items));
    s
}

/// `alloc_vec` in the thread's scratch region if one is entered (see `P::new_scratch`), else like `alloc_vec`.
#[inline]
pub fn alloc_vec_scratch<T: Send + 'static>(items: Vec<T>) -> &'static [T] {
    if items.is_empty() {
        return &[];
    }
    with_scratch_arena(|a| a.alloc_vec(items))
}

/// Moves a `Vec` of arbitrary (possibly non-`Copy`) items into the arena.
#[inline]
pub fn alloc_vec<T: Send + 'static>(items: Vec<T>) -> &'static [T] {
    if items.is_empty() {
        return &[];
    }
    with_arena(|a| a.alloc_vec(items))
}

/// Copies a string into the arena.
#[inline]
pub fn alloc_str(s: &str) -> &'static str {
    if s.is_empty() {
        return "";
    }
    let r: &'static str = with_arena(|a| a.alloc_str(s));
    r
}

/// `alloc_str` in the thread's scratch region if one is entered (see `P::new_scratch`), else like `alloc_str`.
#[inline]
pub fn alloc_str_scratch(s: &str) -> &'static str {
    if s.is_empty() {
        return "";
    }
    let r: &'static str = with_scratch_arena(|a| a.alloc_str(s));
    r
}

/// Allocates a plain `&'static T` (for values that do not need pointer identity semantics).
#[inline]
pub fn alloc<T: Send + 'static>(value: T) -> &'static T {
    with_arena(|a| a.allocate(value).get())
}

/// Bytes in use in the current allocation target (the thread's arena or an entered region), for measurements.
pub fn arena_used_bytes() -> usize {
    with_arena(|a| a.used_ranges().iter().map(|&(_, len)| len).sum())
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
/// `freeze_shared_objects` records every arena allocation made so far (the parsed and bound program) as
/// shared, and `assert_not_shared` panics when a checker writes to such an object.
///
/// Release builds without `checked-cells` compile both to nothing.
pub mod shared_check {
    use crate::arena::Arena;
    use std::sync::{Mutex, OnceLock, RwLock};

    struct ArenaRef(&'static Arena);
    // SAFETY: only used to read chunk bounds while the owning threads are idle.
    unsafe impl Send for ArenaRef {}

    static ARENAS: Mutex<Vec<ArenaRef>> = Mutex::new(Vec::new());
    static FROZEN: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());

    #[cfg(any(debug_assertions, feature = "checked-cells"))]
    pub(super) fn register(arena: &'static Arena) {
        ARENAS.lock().unwrap().push(ArenaRef(arena));
    }

    #[inline]
    pub fn enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();

        if !cfg!(any(debug_assertions, feature = "checked-cells")) {
            return false;
        }
        *ENABLED.get_or_init(|| std::env::var("TSRS_CHECK_SHARED").is_ok_and(|v| v == "1"))
    }

    /// Forgets the recorded shared objects (a new program is about to be bound).
    pub fn thaw() {
        FROZEN.write().unwrap().clear();
    }

    /// Call while no other thread allocates (between binding and checking).
    pub fn freeze_shared_objects() {
        if !enabled() {
            return;
        }
        let mut ranges = Vec::new();
        // The owning threads are idle; the chunk list is only read.
        ranges.extend(
            ARENAS
                .lock()
                .unwrap()
                .iter()
                .flat_map(|arena| arena.0.used_ranges())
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
        let frozen = FROZEN.read().unwrap();
        let i = frozen.partition_point(|&(start, _)| start <= addr);
        assert!(
            !(i > 0 && addr < frozen[i - 1].1),
            "write to shared {what} at {addr:#x} after binding (threading contract, docs/PORTING.md)"
        );
    }
}
