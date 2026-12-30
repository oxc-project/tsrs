//! A closed set of typed payloads that share a common header.
//!
//! A path ends at a leaf in a binary tree of types. Its index is the
//! discriminant stored in the header. Allocation and lookup both accept
//! the same path, so a caller cannot choose a byte offset or attach the
//! wrong type to a discriminant.

#![forbid(unsafe_code)]

use crate::arena::{RecordArena, RecordWriter};
use std::marker::PhantomData;
use std::sync::atomic::Ordering;

/// A typed link from the common header to its concrete payload.
///
/// The block installs the link only after it reaches its final address. All reads use
/// the original borrow, including for over-aligned and zero-sized payloads.
pub struct Field<'a, T>(atomic_ref::AtomicRef<'a, T>);

impl<T> Default for Field<'_, T> {
    fn default() -> Self {
        Self(atomic_ref::AtomicRef::new(None))
    }
}

impl<'a, T> Field<'a, T> {
    #[inline]
    pub fn new(value: &'a T) -> Self {
        Self(atomic_ref::AtomicRef::new(Some(value)))
    }

    #[inline]
    pub fn publish(&self, value: &'a T) {
        // The record can cross workers only after publication. Release also
        // makes initialization visible through a matching acquire in get.
        self.0.store(Some(value), Ordering::Release);
    }

    #[inline]
    pub fn get(&self) -> Option<&'a T> {
        // Acquire pairs with the publication of the initialized block.
        self.0.load(Ordering::Acquire)
    }
}

/// A family can keep a typed field in its label or directly in the header.
/// Projection borrows the header. Only publishing needs the longer lifetime
/// of the allocation containing the payload.
pub trait Project<S: Family, L>: Sized {
    fn slots() -> S::Slots;
    fn project<'s>(slots: &'s S::Slots, label: &'s L) -> Option<&'s Self>;
}

pub trait Publish<'a, S: Family, L>: Project<S, L> {
    fn publish(&'a self, slots: &S::Slots, label: &L);
}
/// A fixed binary tree whose leaves identify the possible payloads.
pub trait Family {
    /// Number of significant bits in a path. A complete tree can use dense labels.
    const BITS: u8 = 8;
    type Tree;
    type Slots: Send + Sync;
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
        assert!(S::BITS <= 8);
        Self { tag: 0, depth: 8 - S::BITS, invariant: PhantomData }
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
        type Snapshot;
        fn read(&self) -> (u8, Self::Snapshot);

        #[inline]
        fn tag(&self) -> u8 {
            self.read().0
        }
    }
}
use sealed::Label;

/// A shared view into an arena block. Only a completed block can publish one.
#[repr(C, align(8))]
pub struct Record<S: Family, H, L> {
    label: L,
    fields: H,
    slots: S::Slots,
    invariant: PhantomData<fn(S) -> S>,
}

/// A header built with a direct borrow of the adjacent payload.
///
/// Install the header only after moving the payload into place. The
/// disjoint fields can then be shared for the lifetime of the allocation.
/// If construction unwinds, the owner still drops the payload.
#[repr(C)]
pub struct Joined<H, D> {
    header: Option<H>,
    data: D,
}

impl<H, D> Joined<H, D> {
    pub const HEADER_OFFSET: usize = std::mem::offset_of!(Self, header);
    pub const PAYLOAD_OFFSET: usize = std::mem::offset_of!(Self, data);
}

impl<H: Send, D: Send> Joined<H, D> {
    #[inline]
    pub fn allocate_with_handle<'a>(
        writer: &RecordWriter<'a, Self>,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (&'a H, crate::ArenaPtr<'a, D>)
    where
        Self: 'a,
    {
        const {
            assert!(std::mem::offset_of!(Self, data).is_multiple_of(8));
            assert!(std::mem::size_of::<D>() != 0);
        }
        let (header, payload) = Self::allocate(writer, data, header);
        (header, crate::ArenaPtr::from_aligned(payload))
    }

    #[inline]
    fn build<'a>(&'a mut self, header: impl FnOnce(&'a D) -> H) -> (&'a H, &'a D) {
        (self.header.insert(header(&self.data)), &self.data)
    }
    #[inline]
    pub fn allocate_local<'a>(
        local: &'a RecordArena,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (&'a H, &'a D)
    where
        Self: 'a,
    {
        local.initialize_dropless(Self { header: None, data }, |slot| slot.build(header))
    }
    #[inline]
    pub fn allocate<'a>(
        writer: &RecordWriter<'a, Self>,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (&'a H, &'a D)
    where
        Self: 'a,
    {
        writer.initialize(Self { header: None, data }, |slot| slot.build(header))
    }
    #[inline]
    pub fn allocate_batch<'a>(
        batch: &crate::arena::RecordBatch<'a, Self>,
        writer: impl FnOnce() -> RecordWriter<'a, Self>,
        data: D,
        header: impl FnOnce(&'a D) -> H,
    ) -> (&'a H, &'a D)
    where
        Self: 'a,
    {
        batch.initialize(Self { header: None, data }, writer, |slot| slot.build(header))
    }
}

/// One allocation containing the header and its aligned payload.
#[repr(C)]
pub struct Block<S: Family, H, L, D> {
    record: Record<S, H, L>,
    data: D,
}

impl<S: Family, H, L, D> Block<S, H, L, D> {
    /// A shared view of a whole block preserves the connection between
    /// the published header and the data borrowed by other records.
    #[inline]
    pub fn parts(&self) -> (&Record<S, H, L>, &D) {
        (&self.record, &self.data)
    }
    pub const HEADER_OFFSET: usize = std::mem::offset_of!(Self, record);
    pub const PAYLOAD_OFFSET: usize = std::mem::offset_of!(Self, data);
}

impl<S: Family, H, L: Label> Record<S, H, L> {
    /// Obtain a handle to a transparent view of this header. The projection
    /// must borrow the header directly on any invocation. It cannot capture
    /// a reference from a guard or from a different allocation.
    #[inline]
    pub fn handle<T>(&self, project: fn(&Self) -> &T) -> crate::ArenaPtr<'_, T> {
        crate::ArenaPtr::from_allocation(crate::arena::Allocation::of_record(self, project))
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
    pub fn payload<D: Project<S, L>>(&self, path: Variant<S, D>) -> &D {
        self.try_payload(path).expect("wrong record variant")
    }

    /// Read the label once when it also decides which representation to use.
    #[inline]
    pub fn try_payload<D: Project<S, L>>(&self, path: Variant<S, D>) -> Option<&D> {
        self.try_payload_with_label(path).0
    }

    /// Read the variant and any link stored alongside it in the same snapshot.
    #[inline]
    pub fn try_payload_with_label<D: Project<S, L>>(
        &self,
        path: Variant<S, D>,
    ) -> (Option<&D>, L::Snapshot) {
        let (tag, snapshot) = self.label.read();
        if tag != path.tag {
            return (None, snapshot);
        }
        (D::project(&self.slots, &self.label), snapshot)
    }
}

impl<'a, T: 'a, S: Family<Slots = Field<'a, T>>, H, L> Record<S, H, L> {
    /// A family with one optional payload can use the link itself to
    /// distinguish an owner from a record that shares someone else's data.
    #[inline]
    pub fn linked_field(&self) -> Option<&'a T> {
        self.slots.get()
    }
}

impl<S: Family, D> Variant<S, D> {
    pub const fn index(self) -> u8 {
        self.tag
    }

    #[inline]
    pub fn header<H, L: Label>(self, fields: H, label: L) -> Record<S, H, L>
    where
        D: Project<S, L>,
    {
        Record {
            fields,
            label: label.with_tag(self.tag),
            slots: D::slots(),
            invariant: PhantomData,
        }
    }

    #[inline]
    pub fn pack<H, L: Label>(self, fields: H, label: L, data: D) -> Block<S, H, L, D>
    where
        D: Send + Sync + Project<S, L>,
    {
        Block { record: self.header(fields, label), data }
    }
}

impl<S: Family, H: Send, L: Label + Send, D: Send + Sync> Block<S, H, L, D> {
    #[inline]
    fn publish<'a>(&'a self) -> (&'a Record<S, H, L>, &'a D)
    where
        D: Publish<'a, S, L>,
    {
        self.data.publish(&self.record.slots, &self.record.label);
        (&self.record, &self.data)
    }

    #[inline]
    pub fn allocate_local<'a>(self, local: &'a RecordArena) -> &'a Record<S, H, L>
    where
        Self: 'a,
        D: Publish<'a, S, L>,
    {
        self.allocate_local_pair(local).0
    }

    /// Keep the original typed payload when the creator still needs to
    /// visit its fields after publishing the header.
    #[inline]
    pub fn allocate_local_pair<'a>(self, local: &'a RecordArena) -> (&'a Record<S, H, L>, &'a D)
    where
        Self: 'a,
        D: Publish<'a, S, L>,
    {
        let block = local.alloc_ref_dropless(self);
        block.publish()
    }

    #[inline]
    pub fn allocate<'a>(self, writer: &RecordWriter<'a, Self>) -> &'a Record<S, H, L>
    where
        Self: 'a,
        D: Publish<'a, S, L>,
    {
        writer.alloc_ref(self).publish().0
    }

    /// Publish a typed header from a batch without exposing the backing slots.
    #[inline]
    pub fn allocate_batch<'a>(
        self,
        batch: &crate::arena::RecordBatch<'a, Self>,
        writer: impl FnOnce() -> RecordWriter<'a, Self>,
    ) -> &'a Record<S, H, L>
    where
        Self: 'a,
        D: Publish<'a, S, L>,
    {
        batch.write(self, writer).get().publish().0
    }

    /// Publish a handle to the payload together with the header. Both fields
    /// borrow the freshly written block. The header's alignment also aligns
    /// the start of the following payload for compression.
    #[inline]
    pub fn allocate_with_handle<'a>(
        self,
        writer: &RecordWriter<'a, Self>,
    ) -> (&'a Record<S, H, L>, crate::ArenaPtr<'a, D>)
    where
        Self: 'a,
        D: Publish<'a, S, L>,
    {
        const {
            assert!(Self::PAYLOAD_OFFSET.is_multiple_of(8));
            assert!(std::mem::size_of::<D>() != 0);
        }
        let (record, data) = self.allocate_pair(writer);
        (record, crate::ArenaPtr::from_aligned(data))
    }

    #[inline]
    pub fn allocate_pair<'a>(self, writer: &RecordWriter<'a, Self>) -> (&'a Record<S, H, L>, &'a D)
    where
        Self: 'a,
        D: Publish<'a, S, L>,
    {
        let block = writer.alloc_ref(self);
        block.publish()
    }
}

/// A record label whose discriminant is supplied by its typed variants.
#[repr(transparent)]
pub struct Tagged<T>(pub T);

pub trait Discriminant {
    fn discriminant(&self) -> u8;
}

impl<T> std::ops::Deref for Tagged<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Discriminant> Label for Tagged<T> {
    type Snapshot = ();
    #[inline]
    fn with_tag(self, tag: u8) -> Self {
        assert_eq!(self.0.discriminant(), tag, "wrong record variant");
        self
    }
    #[inline]
    fn read(&self) -> (u8, ()) {
        (self.0.discriminant(), ())
    }
}

/// A concrete one-byte discriminator, fixed metadata and optional attributes.
/// Validate the discriminator against the payload path at construction.
#[repr(C)]
pub struct Choice<T, F = bool, A = ()> {
    pub kind: T,
    pub flag: F,
    pub attributes: A,
}
impl<T: zerocopy::IntoBytes + zerocopy::Immutable, F, A> Label for Choice<T, F, A> {
    #[inline]
    fn with_tag(self, tag: u8) -> Self {
        assert_eq!(self.tag(), tag, "wrong record variant");
        self
    }
    type Snapshot = ();

    #[inline]
    fn read(&self) -> (u8, ()) {
        const { assert!(size_of::<T>() == 1) };
        (self.kind.as_bytes()[0], ())
    }
}
use super::ArenaPtr;
use crate::OwnedCell;

/// Fixed node metadata. Payload variants carry this in the padding
/// between their discriminant and their aligned field.
pub struct NodeInfo<K, T> {
    kind: K,
    tag: T,
    markers: OwnedCell<u8>,
}

impl<K, T> NodeInfo<K, T> {
    #[inline]
    pub fn new(kind: K, markers: u8, tag: T) -> Self {
        Self { kind, tag, markers: OwnedCell::new(markers) }
    }
}

impl<K, T> AsRef<Self> for NodeInfo<K, T> {
    fn as_ref(&self) -> &Self {
        self
    }
}

/// A mutable parent and the fields of the node's concrete variant.
pub struct Parent<'a, N, K, T = u8, U = NodeInfo<K, T>> {
    parent: OwnedCell<Option<ArenaPtr<'a, N>>>,
    slots: U,
    info: PhantomData<fn() -> (K, T)>,
}

impl<N, K, T: zerocopy::IntoBytes + zerocopy::Immutable, U: AsRef<NodeInfo<K, T>>> Label
    for Parent<'_, N, K, T, U>
{
    #[inline]
    fn with_tag(self, tag: u8) -> Self {
        assert_eq!(self.tag(), tag, "wrong record variant");
        self
    }

    type Snapshot = ();

    #[inline]
    fn read(&self) -> (u8, ()) {
        const { assert!(size_of::<T>() == 1) };
        (self.slots.as_ref().tag.as_bytes()[0], ())
    }
}

impl<'a, N: Sync, K: Copy, T: Copy, U: AsRef<NodeInfo<K, T>>> Parent<'a, N, K, T, U> {
    #[inline]
    pub fn with_slots(slots: U) -> Self {
        Self { parent: OwnedCell::new(None), slots, info: PhantomData }
    }

    #[inline]
    pub fn slots(&self) -> &U {
        &self.slots
    }

    #[inline]
    pub fn variant(&self) -> T {
        self.slots.as_ref().tag
    }

    #[inline]
    pub fn kind(&self) -> K {
        self.slots.as_ref().kind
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
        self.slots.as_ref().markers.get()
    }

    #[inline]
    pub fn mark(&self, mask: u8) {
        let markers = &self.slots.as_ref().markers;
        markers.set(markers.get() | mask);
    }
}

impl<N: Sync, K: Copy, T: Copy> Parent<'_, N, K, T> {
    #[inline]
    pub fn new(kind: K, markers: u8, tag: T) -> Self {
        Self::with_slots(NodeInfo::new(kind, markers, tag))
    }
}

/// A two-way payload choice packed into the high bit of a mutable link.
/// Neither changing the target nor changing its flags can change the
/// choice made when allocating the record.
pub struct Link<'a, A, B, const BIT: u32> {
    target: OwnedCell<super::PointerPair<'a, A, B>>,
    flags: OwnedCell<u32>,
}

impl<'a, A: Sync, B: Sync, const BIT: u32> Label for Link<'a, A, B, BIT> {
    type Snapshot = super::TaggedLink<'a, A, B, BIT>;

    #[inline]
    fn with_tag(self, tag: u8) -> Self {
        assert_eq!(self.tag(), tag);
        self
    }

    #[inline]
    fn read(&self) -> (u8, Self::Snapshot) {
        let link = self.snapshot();
        (((link.flags() >> 24) & 128) as u8, link)
    }
}

impl<'a, A: Sync, B: Sync, const BIT: u32> Link<'a, A, B, BIT> {
    #[inline]
    pub fn new(link: super::TaggedLink<'a, A, B, BIT>) -> Self {
        const { assert!(BIT != 1 << 31) };
        Self { target: OwnedCell::new(link.target()), flags: OwnedCell::new(link.flags()) }
    }

    #[inline]
    pub fn snapshot(&self) -> super::TaggedLink<'a, A, B, BIT> {
        super::TaggedLink::new(self.flags.get(), self.target.get())
    }

    #[inline]
    pub fn publish(&self, link: super::TaggedLink<'a, A, B, BIT>) {
        assert_eq!(self.tag(), ((link.flags() >> 24) & 128) as u8, "cannot change record variant");
        {
            self.flags.set(link.flags());
            self.target.set(link.target());
        }
    }
}
