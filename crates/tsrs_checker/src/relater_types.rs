//! Non-function declarations of `relater.go`.

#![forbid(unsafe_code)]

use std::fmt::Display;
use std::num::NonZeroU32;

use crate::direct_bitflags as bitflags;

use crate::*;

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct SignatureCheckMode: u32 {
        const None = 0;
        const BivariantCallback = 1 << 0;
        const StrictCallback = 1 << 1;
        const IgnoreReturnTypes = 1 << 2;
        const StrictArity = 1 << 3;
        const StrictTopSignature = 1 << 4;
        const Callback = Self::BivariantCallback.bits() | Self::StrictCallback.bits();
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct MinArgumentCountFlags: u32 {
        const None = 0;
        const StrongArityForUntypedJS = 1 << 0;
        const VoidIsNonOptional = 1 << 1;
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct IntersectionState: u32 {
        const None = 0;
        const Source = 1 << 0; // Source type is a constituent of an outer intersection
        const Target = 1 << 1; // Target type is a constituent of an outer intersection
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct RecursionFlags: u32 {
        const None = 0;
        const Source = 1 << 0;
        const Target = 1 << 1;
        const Both = Self::Source.bits() | Self::Target.bits();
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct ExpandingFlags: u8 {
        const None = 0;
        const Source = 1 << 0;
        const Target = 1 << 1;
        const Both = Self::Source.bits() | Self::Target.bits();
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct RelationComparisonResult: u32 {
        const None = 0;
        const Succeeded = 1 << 0;
        const Failed = 1 << 1;
        const ReportsUnmeasurable = 1 << 3;
        const ReportsUnreliable = 1 << 4;
        const ComplexityOverflow = 1 << 5;
        const ReportsMask = Self::ReportsUnmeasurable.bits() | Self::ReportsUnreliable.bits();
        const Overflow = Self::ComplexityOverflow.bits();
    }
}

/// Go `type ErrorReporter func(message *diagnostics.Message, args ...any)`, with the checker passed back.
pub(crate) type ErrorReporter<'db, 'a> =
    &'a mut dyn FnMut(&mut Checker<'db>, &'static Message, &[&dyn Display]);

/// Go `RecursionId{value any}` restricted to `*ast.Node | *ast.Symbol | *Type` (see `asRecursionId`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RecursionId<'db> {
    Node(P<'db, Node<'db>>),
    Symbol(P<'db, Symbol<'db>>),
    Type(P<'db, Type<'db>>),
}

impl<'db> From<P<'db, Node<'db>>> for RecursionId<'db> {
    fn from(v: P<'db, Node<'db>>) -> Self {
        RecursionId::Node(v)
    }
}
impl<'db> From<P<'db, Symbol<'db>>> for RecursionId<'db> {
    fn from(v: P<'db, Symbol<'db>>) -> Self {
        RecursionId::Symbol(v)
    }
}
impl<'db> From<P<'db, Type<'db>>> for RecursionId<'db> {
    fn from(v: P<'db, Type<'db>>) -> Self {
        RecursionId::Type(v)
    }
}

/// Selects a cache and its relater pool in the current checker. These
/// discriminants also index the work census.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Relation {
    #[default]
    Assignable,
    Comparable,
    Subtype,
    StrictSubtype,
    Identity,
}

impl Relation {
    pub(crate) const COUNT: usize = Self::Identity as usize + 1;
}

/// Go's relation cache, `map[CacheHashKey]RelationComparisonResult`, in two tables by key form (see `RelationKey`).
#[derive(Default)]
pub(crate) struct RelationTable {
    /// `RelationKey::Pair` keys: each slot is `key << RELATION_RESULT_BITS | result bits` (8 bytes).
    pub(crate) pairs: hashbrown::HashTable<u64>,
    /// `RelationKey::Hashed` keys -> result bits.
    pub(crate) hashed: FxHashMap<PackedHashKey, u8>,
}

/// The places in a list of properties that a walk visits, in order (`Checker::pick_properties`).
pub(crate) struct PropertyWalk {
    /// `members_reset_epoch` when they were picked. Once it is another one, the source can have other members, and all
    /// further places are visited.
    pub(crate) epoch: u32,
    pub(crate) places: Vec<u16>,
    pub(crate) next: usize,
    pub(crate) visits_all: bool,
}

impl PropertyWalk {
    pub(crate) fn next_place(&mut self, c: &Checker, count: usize) -> Option<usize> {
        if !self.visits_all && self.epoch != c.members_reset_epoch {
            self.visits_all = true;
            self.next = self.next.checked_sub(1).map_or(0, |last| self.places[last] as usize + 1);
        }
        let place = if self.visits_all { self.next } else { *self.places.get(self.next)? as usize };
        self.next += 1;
        (place < count).then_some(place)
    }
}

/// What `Checker::pick_properties` keeps of a long list of properties.
pub(crate) struct LongPropertyList {
    pub(crate) properties: &'static [P<Symbol>],
    pub(crate) names: Option<PropertyNames>,
}

/// The names in a `LongPropertyList`.
pub(crate) struct PropertyNames {
    /// The place of each property, by its name.
    pub(crate) places: hashbrown::HashTable<u16>,
    /// The places of properties whose names `Object` or `Function` may have too: any source can have those.
    pub(crate) augmented: Vec<u16>,
}

impl PropertyNames {
    pub(crate) fn new(properties: &[P<Symbol>], augment_filter: &tsrs_ast::NameFilter) -> Self {
        let mut names = PropertyNames {
            places: hashbrown::HashTable::with_capacity(properties.len()),
            augmented: Vec::new(),
        };
        for (place, property) in (0..).zip(properties) {
            let name = tsrs_ast::HashedName::new(property.name());
            names.places.insert_unique(name.index_hash(), place, |_| unreachable!());
            if augment_filter.may_contain(name) {
                names.augmented.push(place);
            }
        }
        names
    }
}

/// `RelationComparisonResult` uses bits 0-5.
pub(crate) const RELATION_RESULT_BITS: u32 = 6;

/// A relation cache key.
///
/// Go hashes the key bytes of `getRelationKey` to a 128-bit `CacheHashKey`. Almost every key (99.7% on the
/// private monorepo) is the simple form `'s', source id, target id, intersection state`, which is a triple of
/// small numbers: when the ids are below 2^28 and the state below 2^2 it is packed into 58 bits as `Pair` (an
/// injective mapping, no hashing). Every other key (the `'g'` form of generic references, larger ids) is
/// `Hashed`, the same 128-bit hash Go uses. The two forms never denote the same Go key, since the simple form
/// only ever produces `Pair` keys when it fits and Go's `'s'` and `'g'` byte strings differ.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RelationKey {
    Pair(u64),
    Hashed(CacheHashKey),
}

impl RelationKey {
    const ID_BITS: u32 = 28;

    /// The `Pair` form of the simple key, if the triple fits.
    #[inline]
    pub(crate) fn pair(
        source: TypeId,
        target: TypeId,
        intersection_state: IntersectionState,
    ) -> Option<RelationKey> {
        let (s, t, i) = (source.0 as u64, target.0 as u64, intersection_state.bits() as u64);
        (s >> Self::ID_BITS == 0 && t >> Self::ID_BITS == 0 && i >> 2 == 0)
            .then_some(RelationKey::Pair(s | (t << Self::ID_BITS) | (i << (2 * Self::ID_BITS))))
    }
}

/// A `CacheHashKey` without alignment, so a hashed-key slot (key + the result's `u8` bits) is 17 bytes instead of
/// 24. Same bits, same `Hash` input (`hi` then `lo`).
#[repr(C, packed)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackedHashKey {
    hi: u64,
    lo: u64,
}

impl From<CacheHashKey> for PackedHashKey {
    #[inline]
    fn from(k: CacheHashKey) -> Self {
        PackedHashKey { hi: k.hi, lo: k.lo }
    }
}

const _: () = assert!(std::mem::size_of::<(PackedHashKey, u8)>() == 17);

/// Go `TypeDiscriminator`; the `c` field is dropped (methods take `c: &mut Checker`).
pub struct TypeDiscriminator<'db, 'a> {
    pub(crate) props: Vec<P<'db, Symbol<'db>>>,
    pub(crate) is_related_to:
        &'a mut dyn FnMut(&mut Checker<'db>, P<'db, Type<'db>>, P<'db, Type<'db>>) -> Ternary,
}

/// Go `Discriminator` interface. Implementations delegate to the inherent (generated) methods.
pub trait Discriminator<'db> {
    fn len(&mut self, c: &mut Checker<'db>) -> usize; // Number of discriminant properties
    fn name(&mut self, c: &mut Checker<'db>, index: usize) -> &'db str; // Property name of index-th discriminator
    fn matches(&mut self, c: &mut Checker<'db>, index: usize, t: P<'db, Type<'db>>) -> bool; // True if index-th discriminator matches the given type
}

#[derive(Default, Clone, Copy)]
pub struct ErrorState<'db> {
    pub(crate) error_chain: Option<P<'db, ErrorChain<'db>>>,
    pub(crate) related_head: Option<NonZeroU32>,
}

pub struct ErrorChain<'db> {
    pub(crate) next: Option<P<'db, ErrorChain<'db>>>,
    pub(crate) message: &'static Message,
    pub(crate) args: Vec<String>,
}

/// An intersection matches an identity of any constituent. Keep its target until
/// a walk actually asks about it, so computing identity preserves Go's order.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecursionTarget<'db> {
    Empty,
    Node(P<'db, Node<'db>>),
    Symbol(P<'db, Symbol<'db>>),
    Type(P<'db, Type<'db>>),
    Intersection(P<'db, Type<'db>>),
}

impl<'db> From<RecursionId<'db>> for RecursionTarget<'db> {
    #[inline]
    fn from(id: RecursionId<'db>) -> Self {
        match id {
            RecursionId::Node(p) => Self::Node(p),
            RecursionId::Symbol(p) => Self::Symbol(p),
            RecursionId::Type(p) => Self::Type(p),
        }
    }
}

const _: () = assert!(!tsrs_core::COMPRESSED_PTRS || std::mem::size_of::<RecursionTarget>() == 8);

pub struct RelaterStackEntry<'db> {
    pub(crate) t: P<'db, Type<'db>>,
    pub(crate) identity: RecursionTarget<'db>,
}

impl<'db> RelaterStackEntry<'db> {
    pub(crate) fn new(t: P<'db, Type<'db>>) -> RelaterStackEntry<'db> {
        RelaterStackEntry { t, identity: RecursionTarget::Empty }
    }
}

/// The pending keys and both recursion paths change together. Release their
/// guard before entering a recursive comparison or inference action.
#[derive(Default)]
pub(crate) struct RecursionStacks<'db, T> {
    pub(crate) pending: T,
    pub(crate) source: Vec<RelaterStackEntry<'db>>,
    pub(crate) target: Vec<RelaterStackEntry<'db>>,
    pub(crate) expanding: ExpandingFlags,
}

impl<T> RecursionStacks<'_, T> {
    pub(crate) fn clear_paths(&mut self) {
        self.source.clear();
        self.target.clear();
        self.expanding = ExpandingFlags::None;
    }
}

/// Pending relation keys and the lookup table that mirrors a long stack.
/// Borrow them together so a push or reset uses one checked write guard.
#[derive(Default)]
pub(crate) struct MaybeStack {
    pub(crate) keys: Vec<RelationKey>,
    pub(crate) set: Set<RelationKey>,
}

/// Go `Relater`. An arena handle (`P<Relater>`, pooled through `Checker::free_relater` like Go); the `c` field is
/// dropped and every method takes `c: &mut Checker`.
#[derive(Default)]
pub struct Relater<'db> {
    this: std::sync::OnceLock<P<'db, Self>>,
    pub(crate) relation: Relation,
    pub(crate) error_node: tsrs_core::SharedCell<Option<P<'db, Node<'db>>>>,
    pub(crate) error_chain: tsrs_core::SharedCell<Option<P<'db, ErrorChain<'db>>>>,
    // A branch can restore an earlier head and append more diagnostics. Keep
    // every branch intact until all snapshots of this comparison are gone.
    pub(crate) related_head: tsrs_core::SharedCell<Option<NonZeroU32>>,
    related_info: tsrs_core::FrozenCell<Vec<(Option<NonZeroU32>, P<'db, Diagnostic<'db>>)>>,
    related_info_used: tsrs_core::SharedCell<bool>,
    pub(crate) stacks: tsrs_core::FrozenCell<RecursionStacks<'db, MaybeStack>>,
    pub(crate) overflow: tsrs_core::SharedCell<bool>,
    // A remaining budget, not a collection length: Go keeps decrementing it
    // below zero while unwinding a relation and treats every value <= 0 as exhausted.
    pub(crate) relation_count: tsrs_core::SharedCell<isize>,
    pub(crate) next: tsrs_core::SharedCell<Option<P<'db, Relater<'db>>>>,
}

impl<'db> Relater<'db> {
    pub(crate) fn alloc(db: crate::CheckerDb<'db>, relation: Relation) -> P<'db, Self> {
        let relater = db.record(Self { relation, ..Self::default() });
        relater.this.set(relater).unwrap();
        relater
    }

    pub(crate) fn push_related_info(&self, diagnostic: P<'db, Diagnostic<'db>>) {
        let mut entries = self.related_info.borrow_mut();
        // Heads are one-based. None denotes an empty branch.
        let index = u32::try_from(entries.len()).expect("too many related diagnostics");
        let head = NonZeroU32::MIN.checked_add(index).expect("too many related diagnostics");
        entries.push((self.related_head.get(), diagnostic));
        self.related_info_used.set(true);
        self.related_head.set(Some(head));
    }

    pub(crate) fn collect_related_info(&self) -> Vec<P<'db, Diagnostic<'db>>> {
        let mut head = self.related_head.get();
        let mut result = Vec::new();
        if head.is_some() {
            let entries = self.related_info.borrow();
            while let Some(index) = head {
                let (previous, diagnostic) = entries[index.get() as usize - 1];
                result.push(diagnostic);
                head = previous;
            }
            result.reverse();
        }
        result
    }

    pub(crate) fn clear_related_info(&self) {
        // Restoring an empty snapshot can hide previously appended entries.
        if self.related_info_used.get() {
            let mut entries = self.related_info.borrow_mut();
            self.related_head.set(None);
            entries.clear();
            self.related_info_used.set(false);
        }
    }

    /// Both Go comparer methods call isRelatedToEx with the same flags.
    /// Only a signature comparison can carry an outer intersection state.
    #[inline]
    pub(crate) fn comparer(&self, state: IntersectionState) -> TypeComparison<'db> {
        // Keep the public flags and hashed key at their original width.
        const _: () = assert!(IntersectionState::all().bits() <= u8::MAX as u32);
        let bits = u8::try_from(state.bits()).expect("intersection state fits in one byte");
        TypeComparison::Related(*self.this.get().expect("a pooled relater"), bits)
    }
}

/// The hot inference and signature paths carry the operation directly.
/// Only an external callback needs storage for a trait object.
#[derive(Clone, Copy)]
pub(crate) enum TypeComparison<'db> {
    Assignable,
    Related(P<'db, Relater<'db>>, u8),
    External(P<'db, TypeComparer<'db>>),
}

impl<'db> TypeComparison<'db> {
    #[inline]
    pub(crate) fn compare(
        self,
        c: &mut Checker<'db>,
        source: P<'db, Type<'db>>,
        target: P<'db, Type<'db>>,
        report_errors: bool,
    ) -> Ternary {
        match self {
            Self::Assignable => c.compare_types_assignable_worker(source, target, report_errors),
            Self::Related(r, state) => r.is_related_to_ex(
                c,
                source,
                target,
                RecursionFlags::Both,
                report_errors,
                None,
                IntersectionState::from_bits_retain(u32::from(state)),
            ),
            Self::External(callback) => callback.get()(c, source, target, report_errors),
        }
    }
}

// The Go `Discriminator` implementations; the method bodies are the inherent methods in relater_1.rs / checker_15.rs.

impl<'db> Discriminator<'db> for TypeDiscriminator<'db, '_> {
    fn len(&mut self, c: &mut Checker<'db>) -> usize {
        TypeDiscriminator::len(self, c)
    }
    fn name(&mut self, c: &mut Checker<'db>, index: usize) -> &'db str {
        TypeDiscriminator::name(self, c, index)
    }
    fn matches(&mut self, c: &mut Checker<'db>, index: usize, t: P<'db, Type<'db>>) -> bool {
        TypeDiscriminator::matches(self, c, index, t)
    }
}

impl<'db> Discriminator<'db> for ObjectLiteralDiscriminator<'db> {
    fn len(&mut self, c: &mut Checker<'db>) -> usize {
        ObjectLiteralDiscriminator::len(self, c)
    }
    fn name(&mut self, c: &mut Checker<'db>, index: usize) -> &'db str {
        ObjectLiteralDiscriminator::name(self, c, index)
    }
    fn matches(&mut self, c: &mut Checker<'db>, index: usize, t: P<'db, Type<'db>>) -> bool {
        ObjectLiteralDiscriminator::matches(self, c, index, t)
    }
}
