#![forbid(unsafe_code)]

use crate::*;
use tsrs_core::SharedCell;

// TypeMapperKind

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum TypeMapperKind {
    #[default]
    Unknown,
    Simple,
    Array,
    Merged,
}

// TypeMapper

/// Go's mapper implementations, passed a checker at the point of use. Every constructor creates
/// a distinct arena object so active-mapper comparisons see stable identity.
#[repr(align(8))]
pub struct TypeMapper<'db, 'cx> {
    head: SharedCell<MapperHead<'db, 'cx>>,
    tail: SharedCell<MapperTail<'db, 'cx>>,
}

// Recycled slots keep their original kind. The first pointer selects the
// representation, the second carries its other operand and escape bit.
use tsrs_core::ptr::MarkedChoice::{
    First as TypeTarget, Fourth as TripleTarget, Second as MapperTarget, Third as PairTarget,
};
use tsrs_core::ptr::PointerVariants::{
    A as SimpleMap, B as MergedMap, C as CompositeMap, D as InferenceMap, E as PairMap,
    F as TripleMap, G as ConditionalMap, H as RareMap,
};

type MapperHead<'db, 'cx> = tsrs_core::ptr::PointerVariants<
    'cx,
    Type<'db, 'cx>,
    TypeMapper<'db, 'cx>,
    TypeMapper<'db, 'cx>,
    InferenceContext<'db, 'cx>,
    tsrs_core::ptr::FixedArray<'cx, Type<'db, 'cx>, 2>,
    tsrs_core::ptr::FixedArray<'cx, Type<'db, 'cx>, 3>,
    ConditionalSlots<'db, 'cx>,
    ExtraMapper<'db, 'cx>,
>;
type MapperTail<'db, 'cx> = tsrs_core::ptr::MarkedChoice<
    'cx,
    Type<'db, 'cx>,
    TypeMapper<'db, 'cx>,
    tsrs_core::ptr::FixedArray<'cx, Type<'db, 'cx>, 2>,
    tsrs_core::ptr::FixedArray<'cx, Type<'db, 'cx>, 3>,
>;

// Fixed array references retain both input slices without a length
// word for each. A descriptor covers all other lengths, including
// unequal arrays. No source or target gets copied.
type MapperSlices<'a, T> = (&'a [T], &'a [T]);
macro_rules! mapper_arrays {
    ($($tag:ident = $n:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        enum MapperArrays<'a, T> {
            $($tag(&'a [T; $n], &'a [T; $n]),)+
            Other(&'a MapperSlices<'a, T>),
        }

        impl<'a, T: Copy + Sync> MapperArrays<'a, T> {
            fn new(
                db: &'a tsrs_core::arena::Graph<impl Sized>,
                sources: &'a [T],
                targets: &'a [T],
            ) -> Self {
                if sources.len() == targets.len() {
                    match sources.len() {
                        $($n => return Self::$tag(
                            sources.try_into().unwrap(),
                            targets.try_into().unwrap(),
                        ),)+
                        _ => {}
                    }
                }
                Self::Other(P::new(db, (sources, targets)).into_ref())
            }

            #[inline]
            fn slices(self) -> MapperSlices<'a, T> {
                match self {
                    $(Self::$tag(left, right) => (left, right),)+
                    Self::Other(pair) => *pair,
                }
            }
        }
    }
}

// Pairs and triples already fit in the mapper itself.
mapper_arrays!(
    One = 1,
    Four = 4,
    Five = 5,
    Six = 6,
    Seven = 7,
    Eight = 8,
    Nine = 9,
    Ten = 10,
    Eleven = 11,
    Twelve = 12,
    Thirteen = 13,
    Fourteen = 14,
    Fifteen = 15,
    Sixteen = 16
);
type Sources<'db, 'cx> = crate::storage::ListCell<'cx, P<'cx, Type<'db, 'cx>>>;
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ExtraMapper>() == 24);

#[repr(align(8))]
enum ExtraMapper<'db, 'cx> {
    Array(MapperArrays<'cx, P<'cx, Type<'db, 'cx>>>),
    ArrayToSingle { sources: Sources<'db, 'cx>, target: P<'cx, Type<'db, 'cx>> },
    SingleBackreference { source: P<'cx, Type<'db, 'cx>>, target: P<'cx, Type<'db, 'cx>> },
    Deferred { sources: Sources<'db, 'cx>, parent: P<'db, Node<'db>> },
    Function { f: fn(&mut Checker<'db, 'cx>, P<'cx, Type<'db, 'cx>>) -> P<'cx, Type<'db, 'cx>> },
}

const _: () = assert!(size_of::<TypeMapper>() == 2 * size_of::<usize>());

/// A decoded mapper (the Go mapper data structs).
#[derive(Clone, Copy)]
pub enum TypeMapperData<'db, 'cx, 'a> {
    Simple { source: P<'cx, Type<'db, 'cx>>, target: P<'cx, Type<'db, 'cx>> },
    Array { sources: &'a [P<'cx, Type<'db, 'cx>>], targets: &'a [P<'cx, Type<'db, 'cx>>] },
    ConditionalArray(ConditionalSnapshot<'db, 'cx, 'a>),
    ArrayToSingle { sources: &'a [P<'cx, Type<'db, 'cx>>], target: P<'cx, Type<'db, 'cx>> },
    Deferred { sources: &'a [P<'cx, Type<'db, 'cx>>], parent: P<'db, Node<'db>> },
    Function { f: fn(&mut Checker<'db, 'cx>, P<'cx, Type<'db, 'cx>>) -> P<'cx, Type<'db, 'cx>> },
    Merged { m1: P<'cx, TypeMapper<'db, 'cx>>, m2: P<'cx, TypeMapper<'db, 'cx>> },
    Composite { m1: P<'cx, TypeMapper<'db, 'cx>>, m2: P<'cx, TypeMapper<'db, 'cx>> },
    Inference { n: P<'cx, InferenceContext<'db, 'cx>>, fixing: bool },
}

/// An array view can outlive a temporary mapper checkout. Copy the short
/// target list into the view so reusing its slots cannot change that view.
#[derive(Clone, Copy)]
pub struct ConditionalSnapshot<'db, 'cx, 'a> {
    sources: &'a [P<'cx, Type<'db, 'cx>>],
    targets: [P<'cx, Type<'db, 'cx>>; 4],
}

#[repr(align(8))]
struct ConditionalSlots<'db, 'cx> {
    sources: tsrs_core::ptr::ShortPointerList<'cx, Type<'db, 'cx>>,
    // The mapper tail carries the fourth target alongside its escape bit.
    targets: [SharedCell<P<'cx, Type<'db, 'cx>>>; 3],
}

impl<'db: 'cx, 'cx> ConditionalSlots<'db, 'cx> {
    #[inline(never)]
    fn map(
        &self,
        mapper: &TypeMapper<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        self.sources
            .get()
            .iter()
            .position(|&source| source == t)
            .map_or(t, |i| if i == 3 { mapper.target() } else { self.targets[i].get() })
    }

    fn snapshot(&self, last: P<'cx, Type<'db, 'cx>>) -> ConditionalSnapshot<'db, 'cx, '_> {
        let [a, b, c] = self.targets.each_ref().map(SharedCell::get);
        ConditionalSnapshot { sources: self.sources.get(), targets: [a, b, c, last] }
    }
}

impl<'db: 'cx, 'cx> TypeMapperData<'db, 'cx, '_> {
    /// The sources and targets of an array mapper (Go `ArrayMapper`).
    #[inline]
    pub fn array_sources_targets(
        &self,
    ) -> Option<(&[P<'cx, Type<'db, 'cx>>], &[P<'cx, Type<'db, 'cx>>])> {
        match self {
            TypeMapperData::Array { sources, targets } => Some((sources, targets)),
            TypeMapperData::ConditionalArray(snapshot) => {
                Some((snapshot.sources, &snapshot.targets[..snapshot.sources.len()]))
            }
            _ => None,
        }
    }
}

impl<'db: 'cx, 'cx> TypeMapper<'db, 'cx> {
    #[inline]
    fn alloc(
        db: crate::CheckerDb<'db, 'cx>,
        head: MapperHead<'db, 'cx>,
        tail: MapperTail<'db, 'cx>,
    ) -> P<'cx, Self> {
        P::new(&db.data, Self { head: SharedCell::new(head), tail: SharedCell::new(tail) })
    }

    // The worker can reserve adjacent slots for the high-volume mappers.
    // A recycled mapper skips both the batch and the graph writer.
    #[inline]
    fn in_pool(
        pool: &MapperPool<'db, 'cx>,
        head: MapperHead<'db, 'cx>,
        tail: MapperTail<'db, 'cx>,
    ) -> P<'cx, Self> {
        use crate::storage::CheckerRecord;
        pool.batch.alloc(Self { head: SharedCell::new(head), tail: SharedCell::new(tail) }, || {
            Self::writer(pool.db)
        })
    }

    #[inline]
    fn extra(db: crate::CheckerDb<'db, 'cx>, value: ExtraMapper<'db, 'cx>) -> P<'cx, Self> {
        Self::alloc(db, RareMap(P::new(&db.data, value)), TypeTarget(None, false))
    }

    #[inline]
    fn target(&self) -> P<'cx, Type<'db, 'cx>> {
        let TypeTarget(Some(target), _) = self.tail.get() else { unreachable!() };
        target
    }
    #[inline]
    fn second(&self) -> P<'cx, Self> {
        let MapperTarget(Some(m), _) = self.tail.get() else { unreachable!() };
        m
    }

    // A vacant mapper target selects ordered lookup for array-to-single
    // mappers and fixing for inference contexts.
    #[inline]
    fn option(value: bool) -> MapperTail<'db, 'cx> {
        if value { MapperTarget(None, false) } else { TypeTarget(None, false) }
    }
    #[inline]
    fn option_enabled(&self) -> bool {
        matches!(self.tail.get(), MapperTarget(None, _))
    }

    #[inline]
    pub fn data(&self) -> TypeMapperData<'db, 'cx, '_> {
        match self.head.get() {
            SimpleMap(source) => TypeMapperData::Simple { source, target: self.target() },
            PairMap(p) => {
                TypeMapperData::Array { sources: p.array(), targets: self.pair_targets() }
            }
            TripleMap(p) => {
                TypeMapperData::Array { sources: p.array(), targets: self.triple_targets() }
            }
            ConditionalMap(slots) => {
                TypeMapperData::ConditionalArray(slots.into_ref().snapshot(self.target()))
            }
            RareMap(p) => match *p.into_ref() {
                ExtraMapper::Array(pair) => {
                    let (sources, targets) = pair.slices();
                    TypeMapperData::Array { sources, targets }
                }
                ExtraMapper::ArrayToSingle { ref sources, target } => {
                    let sources = sources.get();
                    TypeMapperData::ArrayToSingle { sources, target }
                }
                ExtraMapper::SingleBackreference { ref source, target } => {
                    TypeMapperData::ArrayToSingle { sources: std::slice::from_ref(source), target }
                }
                ExtraMapper::Deferred { ref sources, parent } => {
                    let sources = sources.get();
                    TypeMapperData::Deferred { sources, parent }
                }
                ExtraMapper::Function { f } => TypeMapperData::Function { f },
            },
            MergedMap(m1) => TypeMapperData::Merged { m1, m2: self.second() },
            CompositeMap(m1) => TypeMapperData::Composite { m1, m2: self.second() },
            InferenceMap(n) => TypeMapperData::Inference { n, fixing: self.option_enabled() },
        }
    }

    /// Select the mapper a recycled context can keep. Conditional
    /// inference may have composed it with the outer instantiation.
    #[inline]
    pub(crate) fn context_mapper(
        mapper: P<'cx, Self>,
        context: P<'cx, InferenceContext<'db, 'cx>>,
        fixing: bool,
    ) -> Option<P<'cx, Self>> {
        let candidate = match mapper.head.get() {
            CompositeMap(first) if !fixing => first,
            InferenceMap(owner) if owner == context => {
                return (mapper.option_enabled() == fixing).then_some(mapper);
            }
            _ => return None,
        };
        match candidate.head.get() {
            InferenceMap(owner) if owner == context && !candidate.option_enabled() => {
                Some(candidate)
            }
            _ => None,
        }
    }
    #[inline]
    pub fn escaped(&self) -> bool {
        match self.tail.get() {
            TypeTarget(_, value)
            | MapperTarget(_, value)
            | PairTarget(_, value)
            | TripleTarget(_, value) => value,
        }
    }

    #[inline]
    fn mark_escaped(&self) {
        self.tail.set(match self.tail.get() {
            TypeTarget(value, _) => TypeTarget(value, true),
            MapperTarget(value, _) => MapperTarget(value, true),
            PairTarget(value, _) => PairTarget(value, true),
            TripleTarget(value, _) => TripleTarget(value, true),
        });
    }

    #[inline]
    fn pair_targets(&self) -> &'cx [P<'cx, Type<'db, 'cx>>; 2] {
        let PairTarget(p, _) = self.tail.get() else { unreachable!() };
        p.array()
    }
    #[inline]
    fn triple_targets(&self) -> &'cx [P<'cx, Type<'db, 'cx>>; 3] {
        let TripleTarget(p, _) = self.tail.get() else { unreachable!() };
        p.array()
    }

    /// Whether the mapper may be used after the call that created it returns: it escaped, or it is frozen in a shared
    /// graph, where the escape bit cannot be written.
    #[inline]
    pub(crate) fn outlives_creator(&self) -> bool {
        self.escaped() || tsrs_core::sharedgraph::frozen(self)
    }

    #[inline]
    fn map_fixed<const N: usize>(
        sources: &[P<'cx, Type<'db, 'cx>>; N],
        targets: impl FnOnce() -> &'cx [P<'cx, Type<'db, 'cx>>; N],
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        sources.iter().position(|&s| s == t).map_or(t, |i| targets()[i])
    }

    /// Keep just a single substitution in the recursive caller. Longer maps
    /// dispatch once in `map_other`, including in a composite's right branch.
    #[inline]
    pub(crate) fn map(
        &self,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        let head = self.head.get();
        if let SimpleMap(source) = head {
            return if source == t { self.target() } else { t };
        }
        self.map_other(head, c, t)
    }

    // A merge of two direct substitutions is itself a direct substitution.
    // A composite may need another instantiation if the first step maps t.
    // Limit the lookahead to one level so a cached result never needs an
    // unbounded walk before the active-mapper lookup.
    #[inline]
    pub(crate) fn map_direct(&self, t: P<'cx, Type<'db, 'cx>>) -> Option<P<'cx, Type<'db, 'cx>>> {
        let head = self.head.get();
        match head {
            MergedMap(m) => {
                let first = m.map_leaf(m.head.get(), t)?;
                let second = self.second();
                second.map_leaf(second.head.get(), first)
            }
            CompositeMap(m) => {
                if m.map_leaf(m.head.get(), t)? != t {
                    return None;
                }
                let second = self.second();
                second.map_leaf(second.head.get(), t)
            }
            _ => self.map_leaf(head, t),
        }
    }

    // These cases can neither read the checker stack nor invoke a user of the mapper.
    #[inline]
    fn map_leaf(
        &self,
        head: MapperHead<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> Option<P<'cx, Type<'db, 'cx>>> {
        match head {
            SimpleMap(source) => Some(if t == source { self.target() } else { t }),
            PairMap(p) => Some(Self::map_fixed(p.array(), || self.pair_targets(), t)),
            TripleMap(p) => Some(Self::map_fixed(p.array(), || self.triple_targets(), t)),
            ConditionalMap(slots) => Some(slots.map(self, t)),
            _ => None,
        }
    }

    /// Whether `map_plain` can map: a mapper with lists or single types, or two such ones merged.
    #[inline]
    pub fn is_plain(&self) -> bool {
        self.is_list()
            || matches!(self.data(), TypeMapperData::Merged { m1, m2 } if m1.is_list() && m2.is_list())
    }

    #[inline]
    fn is_list(&self) -> bool {
        matches!(self.first & TAG_MASK, TAG_SIMPLE | TAG_ARRAY | TAG_ARRAY_TO_SINGLE)
    }

    /// `map` of a plain mapper (`is_plain`), which makes no type and calls nothing. Also the place of `t` among the
    /// sources (of the first part, if merged), or `usize::MAX`.
    #[inline]
    pub fn map_plain(&self, t: P<Type>) -> (usize, P<Type>) {
        if let TypeMapperData::Merged { m1, m2 } = self.data() {
            let (place, t1) = m1.map_list(t);
            return (place, m2.map_list(t1).1);
        }
        self.map_list(t)
    }

    /// `map_plain` of a mapper that is not merged.
    #[inline]
    fn map_list(&self, t: P<Type>) -> (usize, P<Type>) {
        let place = match self.data() {
            TypeMapperData::Simple { source, target } if source == t => return (0, target),
            TypeMapperData::Array { sources, targets } => {
                sources.iter().position(|&s| s == t).map(|i| (i, targets[i]))
            }
            TypeMapperData::ArrayToSingle { sources, target } => {
                sources.iter().position(|&s| s == t).map(|i| (i, target))
            }
            _ => None,
        };
        place.unwrap_or((usize::MAX, t))
    }

    #[inline(never)]
    fn map_other(
        &self,
        head: MapperHead<'db, 'cx>,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        match head {
            SimpleMap(_) => unreachable!(),
            PairMap(p) => Self::map_fixed(p.array(), || self.pair_targets(), t),
            TripleMap(p) => Self::map_fixed(p.array(), || self.triple_targets(), t),
            ConditionalMap(slots) => slots.map(self, t),
            RareMap(p) => self.map_extra(p, c, t),
            MergedMap(m1) => {
                let t1 = m1.map(c, t);
                self.second().map(c, t1)
            }
            CompositeMap(m1) => {
                let t1 = m1.map(c, t);
                if t1 != t {
                    return c.instantiate_type(t1, Some(self.second()));
                }
                self.second().map(c, t)
            }
            InferenceMap(n) => self.map_inference(n, c, t),
        }
    }

    // Keep inference and the callbacks in the uncommon mappings out
    // of each recursive merge and composition frame.
    #[inline(never)]
    fn map_extra(
        &self,
        p: P<'cx, ExtraMapper<'db, 'cx>>,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        match *p.into_ref() {
            ExtraMapper::Array(pair) => {
                let (sources, targets) = pair.slices();
                if !self.option_enabled() {
                    return sources.iter().position(|&s| s == t).map_or(t, |i| targets[i]);
                }
                match sources.binary_search_by_key(&t.id, |source| source.id) {
                    Ok(i) if sources[i] == t => targets[i],
                    _ => t,
                }
            }
            ExtraMapper::SingleBackreference { source, target } => {
                if t == source {
                    target
                } else {
                    t
                }
            }
            ExtraMapper::ArrayToSingle { ref sources, target } => {
                let sources = sources.get();
                if sources.contains(&t) { target } else { t }
            }
            ExtraMapper::Deferred { ref sources, parent } => {
                let sources = sources.get();
                sources
                    .iter()
                    .position(|&s| s == t)
                    .map_or(t, |i| c.get_effective_type_argument_at_index(parent, sources, i))
            }
            ExtraMapper::Function { f } => f(c, t),
        }
    }

    #[inline(never)]
    fn map_inference(
        &self,
        n: P<'cx, InferenceContext<'db, 'cx>>,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        let fixing = self.option_enabled();
        let inferences = n.inferences.get();
        if let Some((i, inference)) =
            inferences.iter().enumerate().find(|(_, inference)| t == inference.type_parameter())
        {
            if fixing && !inference.is_fixed.get() {
                // Before committing to an inference, infer from the collected intra-expression sites.
                c.infer_from_intra_expression_sites(n);
                clear_cached_inferences(n.inferences.get());
                inference.is_fixed.set(true);
            }
            return c.get_inferred_type(n, i);
        }
        t
    }

    /// What `map(t)` returns when that computes nothing (`None` otherwise): the simple and array mappers, a deferred
    /// one for a type it does not map, and merged and composite mappers of those (a composite one only where its first
    /// mapper leaves `t` alone; otherwise it instantiates).
    pub fn map_known(&self, t: P<'cx, Type<'db, 'cx>>) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.head.get() {
            SimpleMap(source) => Some(if t == source { self.target() } else { t }),
            PairMap(p) => Some(Self::map_fixed(p.array(), || self.pair_targets(), t)),
            TripleMap(p) => Some(Self::map_fixed(p.array(), || self.triple_targets(), t)),
            ConditionalMap(slots) => Some(slots.map(self, t)),
            RareMap(p) => match *p {
                ExtraMapper::Array(pair) => {
                    let (sources, targets) = pair.slices();
                    Some(sources.iter().position(|&s| s == t).map_or(t, |i| targets[i]))
                }
                ExtraMapper::SingleBackreference { source, target } => {
                    Some(if t == source { target } else { t })
                }
                ExtraMapper::ArrayToSingle { ref sources, target } => {
                    let sources = sources.get();
                    Some(if sources.contains(&t) { target } else { t })
                }
                ExtraMapper::Deferred { ref sources, .. } => {
                    (!sources.get().contains(&t)).then_some(t)
                }
                ExtraMapper::Function { .. } => None,
            },
            InferenceMap(_) => None,
            MergedMap(m1) => self.second().map_known(m1.map_known(t)?),
            CompositeMap(m1) => {
                if m1.map_known(t)? == t {
                    self.second().map_known(t)
                } else {
                    None
                }
            }
        }
    }

    pub fn kind(&self) -> TypeMapperKind {
        match self.head.get() {
            SimpleMap(_) => TypeMapperKind::Simple,
            PairMap(_) | ConditionalMap(_) | TripleMap(_) => TypeMapperKind::Array,
            RareMap(p) if matches!(*p, ExtraMapper::Array(_)) => TypeMapperKind::Array,
            MergedMap(_) => TypeMapperKind::Merged,
            _ => TypeMapperKind::Unknown,
        }
    }

    #[inline]
    pub fn maps_this_only(&self) -> bool {
        let sources = match self.head.get() {
            SimpleMap(source) => return is_this_type_parameter(source),
            RareMap(p) => match *p {
                ExtraMapper::SingleBackreference { source, .. } => {
                    return is_this_type_parameter(source);
                }
                ExtraMapper::Array(pair) => pair.slices().0,
                ExtraMapper::ArrayToSingle { ref sources, .. }
                | ExtraMapper::Deferred { ref sources, .. } => sources.get(),
                ExtraMapper::Function { .. } => return false,
            },
            _ => return false,
        };
        matches!(sources,[source] if is_this_type_parameter(*source))
    }
}

/// Marks `m` escaped, with everything it references that could be recycled. Invariant: an escaped
/// mapper's children are escaped, so the walk stops at the first escaped mapper.
pub fn escape_mapper<'db: 'cx, 'cx>(m: P<'cx, TypeMapper<'db, 'cx>>) {
    // A mapper of the frozen shared-graph seed is never recycled by a fork (it is not the fork's to free), so it counts
    // as escaped; its escape bit cannot be written.
    if m.escaped() || tsrs_core::sharedgraph::frozen(&*m) {
        return;
    }
    m.mark_escaped();
    match m.head.get() {
        MergedMap(m1) | CompositeMap(m1) => {
            escape_mapper(m1);
            escape_mapper(m.second());
        }
        InferenceMap(n) => n.escape(),
        _ => {}
    }
}

/// Private tokens keep the live mapper and its variant together. A stale
/// reference can never point at a free-list link or an unrelated payload.
#[derive(Clone, Copy)]
struct IdleMapper<'db, 'cx>(P<'cx, TypeMapper<'db, 'cx>>);

impl<'db: 'cx, 'cx> IdleMapper<'db, 'cx> {
    #[inline]
    fn take(pool: &MapperPool<'db, 'cx>, class: u8) -> Option<Self> {
        pool.mappers[usize::from(class)].borrow_mut().pop().map(Self)
    }
    #[inline]
    fn keep(self, pool: &MapperPool<'db, 'cx>, class: u8) {
        pool.mappers[usize::from(class)].borrow_mut().push(self.0);
    }
}
const SIMPLE: u8 = 0;
const MERGED: u8 = 1;
const COMPOSITE: u8 = 2;
const CONDITIONAL_ARRAY: u8 = 3;

#[inline]
pub(crate) fn recycle_mapper<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    m: P<'cx, TypeMapper<'db, 'cx>>,
) {
    if m.escaped() || tsrs_core::sharedgraph::frozen(&*m) {
        return;
    }
    let class = match m.head.get() {
        SimpleMap(_) => SIMPLE,
        MergedMap(_) => MERGED,
        CompositeMap(_) => COMPOSITE,
        // Array views may still borrow their lists. Inference mappers
        // are part of their context and are reused only with that context.
        _ => return,
    };
    IdleMapper(m).keep(pool, class);
}

/// Owns a temporary mapping across the recursive conditional check.
pub(crate) struct ConditionalMapper<'db, 'cx>(P<'cx, TypeMapper<'db, 'cx>>);

impl<'db: 'cx, 'cx> ConditionalMapper<'db, 'cx> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn new(
        pool: &MapperPool<'db, 'cx>,
        sources: &'cx [P<'cx, Type<'db, 'cx>>],
        targets: &[P<'cx, Type<'db, 'cx>>],
    ) -> Self {
        let db = pool.db;
        Self(match sources {
            [source] => new_simple_type_mapper(pool, *source, targets[0]),
            [_, _, ..] if sources.len() <= 4 && sources.len() == targets.len() => {
                Self::short_array(pool, sources, targets)
            }
            _ => new_array_type_mapper_copying_targets(db, sources, targets),
        })
    }

    #[cfg_attr(feature = "site-counts", track_caller)]
    fn short_array(
        pool: &MapperPool<'db, 'cx>,
        sources: &'cx [P<'cx, Type<'db, 'cx>>],
        targets: &[P<'cx, Type<'db, 'cx>>],
    ) -> P<'cx, TypeMapper<'db, 'cx>> {
        let db = pool.db;
        crate::sitecount::hit("mapper", "array");
        let mut values = [targets[0]; 4];
        values[..targets.len()].copy_from_slice(targets);
        let [a, b, c, last] = values;
        let values = [a, b, c];
        let tail = TypeTarget(Some(last), false);
        if let Some(IdleMapper(m)) = IdleMapper::take(pool, CONDITIONAL_ARRAY) {
            m.tail.set(tail);
            let ConditionalMap(slots) = m.head.get() else { unreachable!() };
            slots.sources.set(sources);
            for (slot, value) in slots.targets.iter().zip(values) {
                slot.set(value);
            }
            return m;
        }
        TypeMapper::in_pool(
            pool,
            ConditionalMap(P::new(
                &db.data,
                ConditionalSlots {
                    sources: tsrs_core::ptr::ShortPointerList::new(sources),
                    targets: values.map(SharedCell::new),
                },
            )),
            tail,
        )
    }

    #[inline]
    pub(crate) fn mapper(&self) -> P<'cx, TypeMapper<'db, 'cx>> {
        self.0
    }

    #[inline]
    pub(crate) fn recycle(self, pool: &MapperPool<'db, 'cx>) {
        let m = self.0;
        if matches!(m.head.get(), ConditionalMap(_)) {
            // Only this consuming token can return the mapper and all of
            // its slots. They borrow the same checker graph.
            if !m.escaped() && !tsrs_core::sharedgraph::frozen(&*m) {
                IdleMapper(m).keep(pool, CONDITIONAL_ARRAY);
            }
        } else {
            recycle_mapper(pool, m);
        }
    }
}

/// A stored mapper: `tsrs_core::SharedCell<Option<P<TypeMapper>>>` whose `new` / `set` mark the mapper escaped (`escape_mapper`).
#[derive(Default)]
#[repr(transparent)]
pub struct MapperCell<'db, 'cx>(tsrs_core::SharedCell<Option<P<'cx, TypeMapper<'db, 'cx>>>>);

impl<'db: 'cx, 'cx> MapperCell<'db, 'cx> {
    #[inline]
    pub(crate) fn new(m: Option<P<'cx, TypeMapper<'db, 'cx>>>) -> MapperCell<'db, 'cx> {
        if let Some(m) = m {
            escape_mapper(m);
        }
        MapperCell(tsrs_core::SharedCell::new(m))
    }
    #[inline]
    pub(crate) fn get(&self) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        self.0.get()
    }
    #[inline]
    pub(crate) fn set(&self, m: Option<P<'cx, TypeMapper<'db, 'cx>>>) {
        if let Some(m) = m {
            escape_mapper(m);
        }
        self.0.set(m);
    }
}

// Factory functions

impl<'db: 'cx, 'cx> Checker<'db, 'cx> {
    /// Go free function `getMappedType(t, mapper)`; a method because mapping may need the checker.
    pub(crate) fn get_mapped_type(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        mapper: P<'cx, TypeMapper<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        mapper.map(self, get_non_distributed_type_parameter(t).unwrap())
    }

    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn combine_type_mappers(
        pool: &MapperPool<'db, 'cx>,
        m1: Option<P<'cx, TypeMapper<'db, 'cx>>>,
        m2: P<'cx, TypeMapper<'db, 'cx>>,
    ) -> P<'cx, TypeMapper<'db, 'cx>> {
        if let Some(m1) = m1 {
            return new_composite_type_mapper(pool, m1, m2);
        }
        m2
    }

    pub(crate) fn map_type_with_composite_mapper(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        m1: Option<P<'cx, TypeMapper<'db, 'cx>>>,
        m2: P<'cx, TypeMapper<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        let Some(m1) = m1 else {
            return self.get_mapped_type(t, m2);
        };
        let t1 = self.get_mapped_type(t, m1);
        if t1 != t {
            return self.instantiate_type(t1, Some(m2));
        }
        self.get_mapped_type(t, m2)
    }
}

/// A mapping built for one instantiation. Only the constructors below see
/// the handles before use. Instantiation consumes the token so callers can
/// neither recycle the borrowed mapper nor reuse the fresh ones afterwards.
pub(crate) struct InstantiationMapper<'db, 'cx> {
    root: P<'cx, TypeMapper<'db, 'cx>>,
    owned: P<'cx, TypeMapper<'db, 'cx>>,
}

impl<'db: 'cx, 'cx> InstantiationMapper<'db, 'cx> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn append(
        pool: &MapperPool<'db, 'cx>,
        parent: Option<P<'cx, TypeMapper<'db, 'cx>>>,
        parameter: P<'cx, Type<'db, 'cx>>,
        target: P<'cx, Type<'db, 'cx>>,
    ) -> Self {
        let owned = new_simple_type_mapper(
            pool,
            get_non_distributed_type_parameter(parameter).unwrap(),
            target,
        );
        Self { root: merge_type_mappers(pool, parent, owned), owned }
    }

    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn compose(
        pool: &MapperPool<'db, 'cx>,
        parent: Option<P<'cx, TypeMapper<'db, 'cx>>>,
        parameter: P<'cx, Type<'db, 'cx>>,
        target: P<'cx, Type<'db, 'cx>>,
    ) -> Self {
        let owned = new_simple_type_mapper(pool, parameter, target);
        Self { root: Checker::combine_type_mappers(pool, parent, owned), owned }
    }

    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn prepend(
        pool: &MapperPool<'db, 'cx>,
        source: P<'cx, Type<'db, 'cx>>,
        target: P<'cx, Type<'db, 'cx>>,
        parent: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    ) -> Self {
        let owned = new_simple_type_mapper(
            pool,
            get_non_distributed_type_parameter(source).unwrap(),
            target,
        );
        let root = parent.map_or(owned, |parent| new_merged_type_mapper(pool, owned, parent));
        Self { root, owned }
    }

    /// Go newBackreferenceMapper maps the current and subsequent parameters
    /// to unknown before applying the context's non-fixing mapper.
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn for_default(
        pool: &MapperPool<'db, 'cx>,
        context: P<'cx, InferenceContext<'db, 'cx>>,
        index: usize,
        unknown: P<'cx, Type<'db, 'cx>>,
    ) -> Self {
        let db = pool.db;
        let forward_inferences = &context.inferences.get()[index..];
        let owned = if let [info] = forward_inferences {
            crate::sitecount::hit("mapper", "array_to_single");
            TypeMapper::extra(
                db,
                ExtraMapper::SingleBackreference { source: info.type_parameter(), target: unknown },
            )
        } else {
            let parameters: Vec<_> =
                forward_inferences.iter().map(|i| i.type_parameter()).collect();
            new_array_to_single_type_mapper(
                db,
                tsrs_core::alloc_slice(&db.data, &parameters),
                unknown,
            )
        };
        Self {
            root: new_merged_type_mapper(pool, owned, context.non_fixing_mapper(db).unwrap()),
            owned,
        }
    }

    #[inline]
    pub(crate) fn instantiate(
        self,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        let result = c.instantiate_type(t, Some(self.root));
        self.recycle(&c.pool);
        result
    }

    #[inline]
    pub(crate) fn constraint(
        self,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        let result = c.get_conditional_type_instantiation(t, self.root, true, None);
        self.recycle(&c.pool);
        result
    }

    #[inline]
    pub(crate) fn conditional(
        self,
        c: &mut Checker<'db, 'cx>,
        root: P<'cx, ConditionalRoot<'db, 'cx>>,
        for_constraint: bool,
    ) -> P<'cx, Type<'db, 'cx>> {
        let result = c.get_conditional_type(root, Some(self.root), for_constraint, None);
        self.recycle(&c.pool);
        result
    }

    #[inline]
    fn recycle(self, pool: &MapperPool<'db, 'cx>) {
        if self.root != self.owned {
            recycle_mapper(pool, self.root);
        }
        recycle_mapper(pool, self.owned);
    }
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn new_inference_type_mapper<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    n: P<'cx, InferenceContext<'db, 'cx>>,
    fixing: bool,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "inference");
    TypeMapper::alloc(db, InferenceMap(n), TypeMapper::option(fixing))
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn new_type_mapper<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    sources: &'cx [P<'cx, Type<'db, 'cx>>],
    targets: &'cx [P<'cx, Type<'db, 'cx>>],
) -> P<'cx, TypeMapper<'db, 'cx>> {
    let db = pool.db;
    if sources.len() == 1 {
        return new_simple_type_mapper(pool, sources[0], targets[0]);
    }
    new_array_type_mapper(db, sources, targets)
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn merge_type_mappers<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    m1: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    m2: P<'cx, TypeMapper<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    if let Some(m1) = m1 {
        return new_merged_type_mapper(pool, m1, m2);
    }
    m2
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn prepend_type_mapping<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    source: P<'cx, Type<'db, 'cx>>,
    target: P<'cx, Type<'db, 'cx>>,
    mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    let Some(mapper) = mapper else {
        return new_simple_type_mapper(
            pool,
            get_non_distributed_type_parameter(source).unwrap(),
            target,
        );
    };
    new_merged_type_mapper(
        pool,
        new_simple_type_mapper(pool, get_non_distributed_type_parameter(source).unwrap(), target),
        mapper,
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn append_type_mapping<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    source: P<'cx, Type<'db, 'cx>>,
    target: P<'cx, Type<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    let Some(mapper) = mapper else {
        return new_simple_type_mapper(
            pool,
            get_non_distributed_type_parameter(source).unwrap(),
            target,
        );
    };
    new_merged_type_mapper(
        pool,
        mapper,
        new_simple_type_mapper(pool, get_non_distributed_type_parameter(source).unwrap(), target),
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_simple_type_mapper<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    source: P<'cx, Type<'db, 'cx>>,
    target: P<'cx, Type<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "simple");
    if let Some(IdleMapper(m)) = IdleMapper::take(pool, SIMPLE) {
        debug_assert!(matches!(m.head.get(), SimpleMap(_)));
        m.head.set(SimpleMap(source));
        m.tail.set(TypeTarget(Some(target), false));
        return m;
    }
    TypeMapper::in_pool(pool, SimpleMap(source), TypeTarget(Some(target), false))
}

/// Copy temporary targets into the graph before borrowing both arrays.
#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_array_type_mapper_copying_targets<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    sources: &'cx [P<'cx, Type<'db, 'cx>>],
    targets: &[P<'cx, Type<'db, 'cx>>],
) -> P<'cx, TypeMapper<'db, 'cx>> {
    new_array_type_mapper(db, sources, tsrs_core::alloc_slice(&db.data, targets))
}

/// Borrow both slices, preserving their original identity and provenance.
#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_array_type_mapper<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    sources: &'cx [P<'cx, Type<'db, 'cx>>],
    targets: &'cx [P<'cx, Type<'db, 'cx>>],
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "array");
    if sources.len() == targets.len() {
        if let (Ok(s), Ok(t)) = (sources.try_into(), targets.try_into()) {
            return TypeMapper::alloc(
                db,
                PairMap(P::borrow_array(&db.data, s)),
                PairTarget(P::borrow_array(&db.data, t), false),
            );
        }
        if let (Ok(s), Ok(t)) = (sources.try_into(), targets.try_into()) {
            return TypeMapper::alloc(
                db,
                TripleMap(P::borrow_array(&db.data, s)),
                TripleTarget(P::borrow_array(&db.data, t), false),
            );
        }
    }
    let ordered = sources.len() >= 32 && sources.windows(2).all(|pair| pair[0].id < pair[1].id);
    TypeMapper::alloc(
        db,
        RareMap(P::new(
            &db.data,
            ExtraMapper::Array(MapperArrays::new(&db.data, sources, targets)),
        )),
        TypeMapper::option(ordered),
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_array_to_single_type_mapper<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    sources: &'cx [P<'cx, Type<'db, 'cx>>],
    target: P<'cx, Type<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "array_to_single");
    TypeMapper::extra(
        db,
        ExtraMapper::ArrayToSingle { sources: Sources::new(&db.data, sources), target },
    )
}

/// Resolve the first matching parameter's argument on demand. Every target in the
/// reference checker closes over the same parent and parameter list, differing only by index.
#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_deferred_type_mapper<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    sources: &'cx [P<'cx, Type<'db, 'cx>>],
    parent: P<'db, Node<'db>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "deferred");
    TypeMapper::extra(
        db,
        ExtraMapper::Deferred { sources: Sources::new(&db.data, sources), parent },
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_function_type_mapper<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    f: fn(&mut Checker<'db, 'cx>, P<'cx, Type<'db, 'cx>>) -> P<'cx, Type<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "function");
    TypeMapper::extra(db, ExtraMapper::Function { f })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_merged_type_mapper<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    m1: P<'cx, TypeMapper<'db, 'cx>>,
    m2: P<'cx, TypeMapper<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "merged");
    if let Some(IdleMapper(m)) = IdleMapper::take(pool, MERGED) {
        debug_assert!(matches!(m.head.get(), MergedMap(_)));
        m.head.set(MergedMap(m1));
        m.tail.set(MapperTarget(Some(m2), false));
        return m;
    }
    TypeMapper::in_pool(pool, MergedMap(m1), MapperTarget(Some(m2), false))
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_composite_type_mapper<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    m1: P<'cx, TypeMapper<'db, 'cx>>,
    m2: P<'cx, TypeMapper<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "composite");
    if let Some(IdleMapper(m)) = IdleMapper::take(pool, COMPOSITE) {
        debug_assert!(matches!(m.head.get(), CompositeMap(_)));
        m.head.set(CompositeMap(m1));
        m.tail.set(MapperTarget(Some(m2), false));
        return m;
    }
    TypeMapper::in_pool(pool, CompositeMap(m1), MapperTarget(Some(m2), false))
}
