//! A closed set of typed payloads that share a common header.
//!
//! A path ends at a leaf in a binary tree of types. Its index is the
//! discriminant stored in the header. Allocation and lookup both accept
//! the same path, so a caller cannot choose a byte offset or attach the
//! wrong type to a discriminant.

use crate::arena::{RecordArena, RecordWriter};
use std::marker::PhantomData;

/// A fixed binary tree whose leaves identify the possible payloads.
pub trait Family {
    type Tree;
}

/// A terminal in a family's tree. Internal branches are pairs.
pub struct Leaf<T>(PhantomData<T>);

/// A statically checked route from the root to a branch or payload.
/// A left turn is zero and a right turn is one, most significant bit first.
pub struct Path<S: Family, T> {
    tag: u8,
    depth: u8,
    invariant: PhantomData<fn(S, T) -> (S, T)>,
}

impl<S: Family, T> Copy for Path<S, T> {}

impl<S: Family, T> Clone for Path<S, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: Family> Path<S, S::Tree> {
    pub const fn root() -> Self {
        Self { tag: 0, depth: 0, invariant: PhantomData }
    }
}

impl<S: Family, A, B> Path<S, (A, B)> {
    pub const fn split(self) -> (Path<S, A>, Path<S, B>) {
        assert!(self.depth < 8);
        let depth = self.depth + 1;
        (
            Path { tag: self.tag, depth, invariant: PhantomData },
            Path { tag: self.tag | (1 << (8 - depth)), depth, invariant: PhantomData },
        )
    }
}

pub type Variant<S, D> = Path<S, Leaf<D>>;

// Only these labels can verify a tag. No public operation can change an
// existing variant or separate a published header from its payload.
mod sealed {
    pub trait Label {
        fn with_tag(self, tag: u8) -> Self;
        fn tag(&self) -> u8;
    }
}
use sealed::Label;

/// A shared view into an arena block. Only a completed block can publish one.
#[repr(C, align(8))]
pub struct Record<S: Family, H, L> {
    label: L,
    fields: H,
    invariant: PhantomData<fn(S) -> S>,
}

/// One allocation containing the header and its aligned payload.
#[repr(C)]
pub struct Block<S: Family, H, L, D> {
    record: Record<S, H, L>,
    data: D,
}

impl<S: Family, H, L, D> Block<S, H, L, D> {
    pub const HEADER_OFFSET: usize = std::mem::offset_of!(Self, record);
    pub const PAYLOAD_OFFSET: usize = std::mem::offset_of!(Self, data);
}

impl<S: Family, H, L: Label> Record<S, H, L> {
    /// Compress a transparent view of this allocation. Checking the address
    /// lets the caller use a safe reference conversion for the wrapper.
    #[inline]
    pub fn handle<'a, T>(&'a self, view: &'a T) -> crate::ArenaPtr<'a, T> {
        crate::ArenaPtr::from_allocation(crate::arena::Allocation::of_record(self, view))
    }

    #[inline]
    pub fn fields(&self) -> &H {
        &self.fields
    }

    #[inline]
    pub fn label(&self) -> &L {
        &self.label
    }

    #[inline]
    pub fn tag(&self) -> u8 {
        self.label.tag()
    }

    #[inline]
    pub fn payload<D>(&self, path: Variant<S, D>) -> &D {
        self.try_payload(path).expect("wrong record variant")
    }

    /// Read the label once when it also decides which representation to use.
    #[inline]
    pub fn try_payload<D>(&self, path: Variant<S, D>) -> Option<&D> {
        if self.tag() != path.tag {
            return None;
        }
        let offset = Block::<S, H, L, D>::PAYLOAD_OFFSET;
        let start = std::ptr::from_ref(self).addr();
        #[cfg(compressed_ptrs)]
        let data = std::ptr::with_exposed_provenance::<D>(start + offset);
        #[cfg(not(compressed_ptrs))]
        let data = crate::arena::origins::containing(start).with_addr(start + offset).cast::<D>();
        // SAFETY: records are published only by Block::allocate[_local].
        // They are the first field of a live Block. Both construction and
        // this check use a path through the same invariant family. A leaf
        // cannot be split and distinct leaves differ at a branch, so the
        // tag identifies exactly D. The reservation or containing slab
        // supplies the provenance of the entire allocation. Its owner
        // outlives this borrow of the header.
        Some(unsafe { &*data })
    }
}

impl<S: Family, D> Variant<S, D> {
    pub const fn index(self) -> u8 {
        self.tag
    }

    #[inline]
    pub fn pack<H, L: Label>(self, fields: H, label: L, data: D) -> Block<S, H, L, D>
    where
        D: Send + Sync,
    {
        Block {
            record: Record { fields, label: label.with_tag(self.tag), invariant: PhantomData },
            data,
        }
    }
}

impl<S: Family, H: Send, L: Label + Send, D: Send + Sync> Block<S, H, L, D> {
    #[inline]
    pub fn allocate_local<'a>(self, local: &'a RecordArena) -> &'a Record<S, H, L>
    where
        Self: 'a,
    {
        &local.alloc_ref_dropless(self).record
    }

    #[inline]
    pub fn allocate<'a>(self, writer: &RecordWriter<'a, Self>) -> &'a Record<S, H, L>
    where
        Self: 'a,
    {
        &writer.alloc_ref(self).record
    }

    #[inline]
    pub fn allocate_pair<'a>(self, writer: &RecordWriter<'a, Self>) -> (&'a Record<S, H, L>, &'a D)
    where
        Self: 'a,
    {
        let block = writer.alloc_ref(self);
        (&block.record, &block.data)
    }
}

use super::ArenaPtr;
#[cfg(all(not(compressed_ptrs), target_pointer_width = "64"))]
use super::HeaderLink;
use crate::SharedCell;

/// A parent, a small kind, the payload index and two marker bits.
/// Only the parent and markers can change after allocation.
#[cfg(any(compressed_ptrs, target_pointer_width = "32"))]
pub struct Parent<'a, N, K> {
    parent: SharedCell<Option<ArenaPtr<'a, N>>>,
    kind: K,
    tag: u8,
    markers: SharedCell<u8>,
}

#[cfg(any(compressed_ptrs, target_pointer_width = "32"))]
impl<N, K> Label for Parent<'_, N, K> {
    fn with_tag(self, tag: u8) -> Self {
        Self { tag, ..self }
    }

    #[inline]
    fn tag(&self) -> u8 {
        self.tag
    }
}

#[cfg(any(compressed_ptrs, target_pointer_width = "32"))]
impl<'a, N: Sync, K: Copy> Parent<'a, N, K> {
    #[inline]
    pub fn new(kind: K, _code: u16, markers: u8) -> Self {
        Self { parent: SharedCell::new(None), kind, tag: 0, markers: SharedCell::new(markers) }
    }

    #[inline]
    pub fn kind(&self, _decode: impl FnOnce(u16) -> K) -> K {
        self.kind
    }

    #[inline]
    pub fn parent(&self) -> Option<ArenaPtr<'a, N>> {
        self.parent.get()
    }

    #[inline]
    pub fn set_parent(&self, parent: Option<ArenaPtr<'a, N>>) {
        self.parent.set(parent);
    }

    #[inline]
    pub fn markers(&self) -> u8 {
        self.markers.get()
    }

    #[inline]
    pub fn mark(&self, mask: u8) {
        self.markers.set(self.markers.get() | mask);
    }
}

#[cfg(all(not(compressed_ptrs), target_pointer_width = "64"))]
pub struct Parent<'a, N, K> {
    link: SharedCell<HeaderLink<'a, N>>,
    kind: PhantomData<K>,
}

#[cfg(all(not(compressed_ptrs), target_pointer_width = "64"))]
impl<N, K> Label for Parent<'_, N, K> {
    #[inline]
    fn with_tag(self, tag: u8) -> Self {
        let bits = self.link.get().metadata() & !(0xff << 9);
        Self {
            link: SharedCell::new(HeaderLink::new(None, bits | (u32::from(tag) << 9))),
            kind: PhantomData,
        }
    }

    #[inline]
    fn tag(&self) -> u8 {
        (self.link.get().metadata() >> 9) as u8
    }
}

#[cfg(all(not(compressed_ptrs), target_pointer_width = "64"))]
impl<'a, N: Sync, K: Copy> Parent<'a, N, K> {
    #[inline]
    pub fn new(_kind: K, code: u16, markers: u8) -> Self {
        assert!(code < 512);
        let markers = (markers & 1) | (u8::from(markers > 1) << 1);
        let bits = u32::from(code) | (u32::from(markers) << 17);
        Self { link: SharedCell::new(HeaderLink::new(None, bits)), kind: PhantomData }
    }

    #[inline]
    pub fn kind(&self, decode: impl FnOnce(u16) -> K) -> K {
        decode((self.link.get().metadata() & 511) as u16)
    }

    #[inline]
    pub fn parent(&self) -> Option<ArenaPtr<'a, N>> {
        self.link.get().parent()
    }

    #[inline]
    pub fn set_parent(&self, parent: Option<ArenaPtr<'a, N>>) {
        self.link.set(HeaderLink::new(parent, self.link.get().metadata()));
    }

    #[inline]
    pub fn markers(&self) -> u8 {
        (self.link.get().metadata() >> 17) as u8
    }

    #[inline]
    pub fn mark(&self, mask: u8) {
        assert!(mask < 4);
        let link = self.link.get();
        self.link.set(HeaderLink::new(link.parent(), link.metadata() | (u32::from(mask) << 17)));
    }
}

/// A two-way payload choice packed into the high bit of a mutable link.
/// Neither changing the target nor changing its flags can change the
/// choice made when allocating the record.
pub struct Link<'a, A, B, const BIT: u32> {
    #[cfg(compressed_ptrs)]
    word: SharedCell<super::TaggedLink<'a, A, B, BIT>>,
    #[cfg(not(compressed_ptrs))]
    target: SharedCell<super::PointerPair<'a, A, B>>,
    #[cfg(not(compressed_ptrs))]
    flags: SharedCell<u32>,
}

impl<A: Sync, B: Sync, const BIT: u32> Label for Link<'_, A, B, BIT> {
    #[inline]
    fn with_tag(self, tag: u8) -> Self {
        assert_eq!(self.tag(), tag);
        self
    }

    #[inline]
    fn tag(&self) -> u8 {
        ((self.snapshot().flags() >> 24) & 128) as u8
    }
}

impl<'a, A: Sync, B: Sync, const BIT: u32> Link<'a, A, B, BIT> {
    #[inline]
    pub fn new(link: super::TaggedLink<'a, A, B, BIT>) -> Self {
        const { assert!(BIT != 1 << 31) };
        Self {
            #[cfg(compressed_ptrs)]
            word: SharedCell::new(link),
            #[cfg(not(compressed_ptrs))]
            target: SharedCell::new(link.target()),
            #[cfg(not(compressed_ptrs))]
            flags: SharedCell::new(link.flags()),
        }
    }

    #[inline]
    pub fn snapshot(&self) -> super::TaggedLink<'a, A, B, BIT> {
        #[cfg(compressed_ptrs)]
        return self.word.get();
        #[cfg(not(compressed_ptrs))]
        return super::TaggedLink::new(self.flags.get(), self.target.get());
    }

    #[inline]
    pub fn publish(&self, link: super::TaggedLink<'a, A, B, BIT>) {
        assert_eq!(self.tag(), ((link.flags() >> 24) & 128) as u8, "cannot change record variant");
        #[cfg(compressed_ptrs)]
        self.word.set(link);
        #[cfg(not(compressed_ptrs))]
        {
            self.flags.set(link.flags());
            self.target.set(link.target());
        }
    }
}
