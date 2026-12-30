#![forbid(unsafe_code)]

use crate::*;
use tsrs_core::{SharedCell, ThinSlice};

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
pub struct TypeMapper<'db, 'cx>(MapperValue<'db, 'cx>);

// Each variant carries the escape marker next to its discriminant.
#[repr(u8)]
enum MapperValue<'db, 'cx> {
    Simple {
        escaped: tsrs_core::SharedCell<bool>,
        source: SharedCell<P<'cx, Type<'db, 'cx>>>,
        target: SharedCell<P<'cx, Type<'db, 'cx>>>,
    },
    // Short maps borrow both arrays at their original addresses. The array
    // length in the variant replaces two out-of-line slice descriptors.
    Pair {
        escaped: SharedCell<bool>,
        sources: &'cx [P<'cx, Type<'db, 'cx>>; 2],
        targets: &'cx [P<'cx, Type<'db, 'cx>>; 2],
    },
    Triple {
        escaped: SharedCell<bool>,
        sources: &'cx [P<'cx, Type<'db, 'cx>>; 3],
        targets: &'cx [P<'cx, Type<'db, 'cx>>; 3],
    },
    Quad {
        escaped: SharedCell<bool>,
        sources: &'cx [P<'cx, Type<'db, 'cx>>; 4],
        targets: &'cx [P<'cx, Type<'db, 'cx>>; 4],
    },
    Array {
        escaped: tsrs_core::SharedCell<bool>,
        ordered: bool,
        targets: P<'cx, &'cx [P<'cx, Type<'db, 'cx>>]>,
        sources: ThinSlice<'cx, P<'cx, Type<'db, 'cx>>>,
    },
    ArrayToSingle {
        escaped: tsrs_core::SharedCell<bool>,
        target: P<'cx, Type<'db, 'cx>>,
        sources: ThinSlice<'cx, P<'cx, Type<'db, 'cx>>>,
    },
    Deferred {
        escaped: tsrs_core::SharedCell<bool>,
        parent: P<'db, Node<'db>>,
        sources: ThinSlice<'cx, P<'cx, Type<'db, 'cx>>>,
    },
    Function {
        escaped: tsrs_core::SharedCell<bool>,
        f: fn(&mut Checker<'db, 'cx>, P<'cx, Type<'db, 'cx>>) -> P<'cx, Type<'db, 'cx>>,
    },
    Merged {
        escaped: tsrs_core::SharedCell<bool>,
        m1: SharedCell<P<'cx, TypeMapper<'db, 'cx>>>,
        m2: SharedCell<P<'cx, TypeMapper<'db, 'cx>>>,
    },
    Composite {
        escaped: tsrs_core::SharedCell<bool>,
        m1: SharedCell<P<'cx, TypeMapper<'db, 'cx>>>,
        m2: SharedCell<P<'cx, TypeMapper<'db, 'cx>>>,
    },
    Inference {
        escaped: tsrs_core::SharedCell<bool>,
        fixing: bool,
        n: P<'cx, InferenceContext<'db, 'cx>>,
    },
    // A default for the last type parameter has one forward reference. Keep
    // its handle inline but preserve the array-to-single kind for comparison.
    SingleBackreference {
        escaped: tsrs_core::SharedCell<bool>,
        source: P<'cx, Type<'db, 'cx>>,
        target: P<'cx, Type<'db, 'cx>>,
    },
    // Conditional instantiation owns its targets. Keep this separate from
    // Pair, whose caller can observe the identity of both input slices.
    ConditionalArray {
        escaped: SharedCell<bool>,
        slots: P<'cx, ConditionalSlots<'db, 'cx>>,
    },
}

const _: () = assert!(
    std::mem::size_of::<TypeMapper>() == if std::mem::size_of::<P<Type>>() == 4 { 16 } else { 24 }
);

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

struct ConditionalSlots<'db, 'cx> {
    sources: tsrs_core::ptr::ShortPointerList<'cx, Type<'db, 'cx>>,
    targets: [SharedCell<P<'cx, Type<'db, 'cx>>>; 4],
}

impl<'db: 'cx, 'cx> ConditionalSlots<'db, 'cx> {
    #[inline(never)]
    fn map(&self, t: P<'cx, Type<'db, 'cx>>) -> P<'cx, Type<'db, 'cx>> {
        self.sources
            .get()
            .iter()
            .position(|&source| source == t)
            .map_or(t, |i| self.targets[i].get())
    }

    fn snapshot(&self) -> ConditionalSnapshot<'db, 'cx, '_> {
        ConditionalSnapshot {
            sources: self.sources.get(),
            targets: self.targets.each_ref().map(SharedCell::get),
        }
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
    fn alloc(db: crate::CheckerDb<'db, 'cx>, value: MapperValue<'db, 'cx>) -> P<'cx, Self> {
        P::new(&db.data, Self(value))
    }

    /// The mapper's kind and payload. A singleton backreference borrows its inline source.
    #[inline]
    pub fn data(&self) -> TypeMapperData<'db, 'cx, '_> {
        match self.0 {
            MapperValue::Simple { ref source, ref target, .. } => {
                TypeMapperData::Simple { source: source.get(), target: target.get() }
            }
            MapperValue::Pair { sources, targets, .. } => {
                TypeMapperData::Array { sources, targets }
            }
            MapperValue::Triple { sources, targets, .. } => {
                TypeMapperData::Array { sources, targets }
            }
            MapperValue::Quad { sources, targets, .. } => {
                TypeMapperData::Array { sources, targets }
            }
            MapperValue::Array { ref sources, targets, .. } => {
                TypeMapperData::Array { sources: sources.get(), targets: targets.into_ref() }
            }
            MapperValue::ConditionalArray { ref slots, .. } => {
                TypeMapperData::ConditionalArray(slots.snapshot())
            }
            MapperValue::ArrayToSingle { ref sources, target, .. } => {
                TypeMapperData::ArrayToSingle { sources: sources.get(), target }
            }
            MapperValue::SingleBackreference { ref source, target, .. } => {
                TypeMapperData::ArrayToSingle { sources: std::slice::from_ref(source), target }
            }
            MapperValue::Deferred { ref sources, parent, .. } => {
                TypeMapperData::Deferred { sources: sources.get(), parent }
            }
            MapperValue::Function { f, .. } => TypeMapperData::Function { f },
            MapperValue::Merged { ref m1, ref m2, .. } => {
                TypeMapperData::Merged { m1: m1.get(), m2: m2.get() }
            }
            MapperValue::Composite { ref m1, ref m2, .. } => {
                TypeMapperData::Composite { m1: m1.get(), m2: m2.get() }
            }
            MapperValue::Inference { n, fixing, .. } => TypeMapperData::Inference { n, fixing },
        }
    }

    #[inline]
    fn escape_marker(&self) -> &tsrs_core::SharedCell<bool> {
        match &self.0 {
            MapperValue::Simple { escaped, .. }
            | MapperValue::Pair { escaped, .. }
            | MapperValue::Triple { escaped, .. }
            | MapperValue::Quad { escaped, .. }
            | MapperValue::Array { escaped, .. }
            | MapperValue::ConditionalArray { escaped, .. }
            | MapperValue::ArrayToSingle { escaped, .. }
            | MapperValue::SingleBackreference { escaped, .. }
            | MapperValue::Deferred { escaped, .. }
            | MapperValue::Function { escaped, .. }
            | MapperValue::Merged { escaped, .. }
            | MapperValue::Composite { escaped, .. }
            | MapperValue::Inference { escaped, .. } => escaped,
        }
    }

    #[inline]
    pub fn escaped(&self) -> bool {
        self.escape_marker().get()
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
        targets: &[P<'cx, Type<'db, 'cx>>; N],
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        sources.iter().position(|&s| s == t).map_or(t, |i| targets[i])
    }

    /// Keep just a single substitution in the recursive caller. Longer maps
    /// dispatch once in `map_other`, including in a composite's right branch.
    #[inline]
    pub(crate) fn map(
        &self,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let MapperValue::Simple { ref source, ref target, .. } = self.0 {
            return if t == source.get() { target.get() } else { t };
        }
        self.map_other(c, t)
    }

    // These cases can neither read the checker stack nor invoke a user of the mapper.
    #[inline]
    pub(crate) fn map_direct(&self, t: P<'cx, Type<'db, 'cx>>) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.0 {
            MapperValue::Simple { ref source, ref target, .. } => {
                Some(if t == source.get() { target.get() } else { t })
            }
            MapperValue::Pair { sources, targets, .. } => {
                Some(Self::map_fixed(sources, targets, t))
            }
            MapperValue::Triple { sources, targets, .. } => {
                Some(Self::map_fixed(sources, targets, t))
            }
            MapperValue::Quad { sources, targets, .. } => {
                Some(Self::map_fixed(sources, targets, t))
            }
            MapperValue::ConditionalArray { slots, .. } => Some(slots.map(t)),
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
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        match self.0 {
            MapperValue::Simple { .. } => unreachable!(),
            MapperValue::Pair { .. }
            | MapperValue::Triple { .. }
            | MapperValue::Quad { .. }
            | MapperValue::ConditionalArray { .. } => self.map_direct(t).unwrap(),
            MapperValue::SingleBackreference { source, target, .. } => {
                if t == source {
                    target
                } else {
                    t
                }
            }
            MapperValue::Array { ref sources, targets, ordered, .. } => {
                let sources = sources.get();
                if !ordered {
                    return sources
                        .iter()
                        .position(|&s| s == t)
                        .map_or(t, |i| targets.into_ref()[i]);
                }
                match sources.binary_search_by_key(&t.id, |source| source.id) {
                    Ok(i) if sources[i] == t => targets.into_ref()[i],
                    _ => t,
                }
            }
            MapperValue::ArrayToSingle { ref sources, target, .. } => {
                if sources.get().contains(&t) { target } else { t }
            }
            MapperValue::Deferred { parent, ref sources, .. } => {
                let sources = sources.get();
                sources.iter().position(|&source| source == t).map_or(t, |index| {
                    c.get_effective_type_argument_at_index(parent, sources, index)
                })
            }
            MapperValue::Function { f, .. } => f(c, t),
            MapperValue::Merged { ref m1, ref m2, .. } => {
                let t1 = m1.get().map(c, t);
                m2.get().map(c, t1)
            }
            MapperValue::Composite { ref m1, ref m2, .. } => {
                let t1 = m1.get().map(c, t);
                if t1 != t {
                    return c.instantiate_type(t1, Some(m2.get()));
                }
                m2.get().map(c, t)
            }
            MapperValue::Inference { n, fixing, .. } => {
                let inferences = n.inferences.get();
                if let Some((i, inference)) = inferences
                    .iter()
                    .enumerate()
                    .find(|(_, inference)| t == inference.type_parameter())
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
        }
    }

    /// What `map(t)` returns when that computes nothing (`None` otherwise): the simple and array mappers, a deferred
    /// one for a type it does not map, and merged and composite mappers of those (a composite one only where its first
    /// mapper leaves `t` alone; otherwise it instantiates).
    pub fn map_known(&self, t: P<'cx, Type<'db, 'cx>>) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.0 {
            MapperValue::Simple { ref source, ref target, .. } => {
                Some(if t == source.get() { target.get() } else { t })
            }
            MapperValue::SingleBackreference { source, target, .. } => {
                Some(if t == source { target } else { t })
            }
            MapperValue::Pair { sources, targets, .. } => {
                Some(Self::map_fixed(sources, targets, t))
            }
            MapperValue::Triple { sources, targets, .. } => {
                Some(Self::map_fixed(sources, targets, t))
            }
            MapperValue::Quad { sources, targets, .. } => {
                Some(Self::map_fixed(sources, targets, t))
            }
            MapperValue::Array { ref sources, targets, .. } => Some(
                sources.get().iter().position(|&s| s == t).map_or(t, |i| targets.into_ref()[i]),
            ),
            MapperValue::ConditionalArray { slots, .. } => Some(slots.map(t)),
            MapperValue::ArrayToSingle { ref sources, target, .. } => {
                Some(if sources.get().contains(&t) { target } else { t })
            }
            MapperValue::Deferred { ref sources, .. } => (!sources.get().contains(&t)).then_some(t),
            MapperValue::Function { .. } | MapperValue::Inference { .. } => None,
            MapperValue::Merged { ref m1, ref m2, .. } => {
                m2.get().map_known(m1.get().map_known(t)?)
            }
            MapperValue::Composite { ref m1, ref m2, .. } => {
                if m1.get().map_known(t)? == t {
                    m2.get().map_known(t)
                } else {
                    None
                }
            }
        }
    }

    pub fn kind(&self) -> TypeMapperKind {
        match self.0 {
            MapperValue::Simple { .. } => TypeMapperKind::Simple,
            MapperValue::Pair { .. }
            | MapperValue::Triple { .. }
            | MapperValue::Quad { .. }
            | MapperValue::ConditionalArray { .. }
            | MapperValue::Array { .. } => TypeMapperKind::Array,
            MapperValue::Merged { .. } => TypeMapperKind::Merged,
            _ => TypeMapperKind::Unknown,
        }
    }

    #[inline]
    pub fn maps_this_only(&self) -> bool {
        // Only the sources matter. In particular a fixed array can never be a singleton.
        let sources = match self.0 {
            MapperValue::Simple { ref source, .. } => return is_this_type_parameter(source.get()),
            MapperValue::SingleBackreference { source, .. } => {
                return is_this_type_parameter(source);
            }
            MapperValue::Array { ref sources, .. }
            | MapperValue::ArrayToSingle { ref sources, .. }
            | MapperValue::Deferred { ref sources, .. } => sources.get(),
            _ => return false,
        };
        matches!(sources, [source] if is_this_type_parameter(*source))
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
    m.escape_marker().set(true);
    match m.0 {
        MapperValue::Merged { ref m1, ref m2, .. }
        | MapperValue::Composite { ref m1, ref m2, .. } => {
            escape_mapper(m1.get());
            escape_mapper(m2.get());
        }
        MapperValue::Inference { n, .. } => n.escape(),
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
    let class = match m.0 {
        MapperValue::Simple { .. } => SIMPLE,
        MapperValue::Merged { .. } => MERGED,
        MapperValue::Composite { .. } => COMPOSITE,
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
        if let Some(IdleMapper(m)) = IdleMapper::take(pool, CONDITIONAL_ARRAY) {
            let MapperValue::ConditionalArray { slots, .. } = m.0 else { unreachable!() };
            slots.sources.set(sources);
            for (slot, value) in slots.targets.iter().zip(values) {
                slot.set(value);
            }
            return m;
        }
        TypeMapper::alloc(
            db,
            MapperValue::ConditionalArray {
                escaped: SharedCell::new(false),
                slots: P::new(
                    &db.data,
                    ConditionalSlots {
                        sources: tsrs_core::ptr::ShortPointerList::new(sources),
                        targets: values.map(SharedCell::new),
                    },
                ),
            },
        )
    }

    #[inline]
    pub(crate) fn mapper(&self) -> P<'cx, TypeMapper<'db, 'cx>> {
        self.0
    }

    #[inline]
    pub(crate) fn recycle(self, pool: &MapperPool<'db, 'cx>) {
        let m = self.0;
        if matches!(m.0, MapperValue::ConditionalArray { .. }) {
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
            TypeMapper::alloc(
                db,
                MapperValue::SingleBackreference {
                    escaped: tsrs_core::SharedCell::new(false),
                    source: info.type_parameter(),
                    target: unknown,
                },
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
    TypeMapper::alloc(
        db,
        MapperValue::Inference { escaped: tsrs_core::SharedCell::new(false), n, fixing },
    )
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
    let db = pool.db;
    crate::sitecount::hit("mapper", "simple");
    if let Some(IdleMapper(m)) = IdleMapper::take(pool, SIMPLE) {
        let MapperValue::Simple { source: ref old_source, target: ref old_target, .. } = m.0 else {
            unreachable!()
        };
        old_source.set(source);
        old_target.set(target);
        return m;
    }
    TypeMapper::alloc(
        db,
        MapperValue::Simple {
            escaped: SharedCell::new(false),
            source: SharedCell::new(source),
            target: SharedCell::new(target),
        },
    )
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
    if let (Ok(sources), Ok(targets)) = (sources.try_into(), targets.try_into()) {
        return TypeMapper::alloc(
            db,
            MapperValue::Pair { escaped: SharedCell::new(false), sources, targets },
        );
    }
    if let (Ok(sources), Ok(targets)) = (sources.try_into(), targets.try_into()) {
        return TypeMapper::alloc(
            db,
            MapperValue::Triple { escaped: SharedCell::new(false), sources, targets },
        );
    }
    if let (Ok(sources), Ok(targets)) = (sources.try_into(), targets.try_into()) {
        return TypeMapper::alloc(
            db,
            MapperValue::Quad { escaped: SharedCell::new(false), sources, targets },
        );
    }
    let ordered = sources.len() >= 32 && sources.windows(2).all(|pair| pair[0].id < pair[1].id);
    TypeMapper::alloc(
        db,
        MapperValue::Array {
            escaped: tsrs_core::SharedCell::new(false),
            ordered,
            sources: ThinSlice::new(&db.data, sources),
            targets: P::new(&db.data, targets),
        },
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_array_to_single_type_mapper<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    sources: &'cx [P<'cx, Type<'db, 'cx>>],
    target: P<'cx, Type<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "array_to_single");
    TypeMapper::alloc(
        db,
        MapperValue::ArrayToSingle {
            escaped: tsrs_core::SharedCell::new(false),
            sources: ThinSlice::new(&db.data, sources),
            target,
        },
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
    TypeMapper::alloc(
        db,
        MapperValue::Deferred {
            escaped: tsrs_core::SharedCell::new(false),
            parent,
            sources: ThinSlice::new(&db.data, sources),
        },
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_function_type_mapper<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    f: fn(&mut Checker<'db, 'cx>, P<'cx, Type<'db, 'cx>>) -> P<'cx, Type<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    crate::sitecount::hit("mapper", "function");
    TypeMapper::alloc(db, MapperValue::Function { escaped: tsrs_core::SharedCell::new(false), f })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_merged_type_mapper<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    m1: P<'cx, TypeMapper<'db, 'cx>>,
    m2: P<'cx, TypeMapper<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    let db = pool.db;
    crate::sitecount::hit("mapper", "merged");
    if let Some(IdleMapper(m)) = IdleMapper::take(pool, MERGED) {
        let MapperValue::Merged { m1: ref first, m2: ref second, .. } = m.0 else { unreachable!() };
        first.set(m1);
        second.set(m2);
        return m;
    }
    TypeMapper::alloc(
        db,
        MapperValue::Merged {
            escaped: SharedCell::new(false),
            m1: SharedCell::new(m1),
            m2: SharedCell::new(m2),
        },
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_composite_type_mapper<'db: 'cx, 'cx>(
    pool: &MapperPool<'db, 'cx>,
    m1: P<'cx, TypeMapper<'db, 'cx>>,
    m2: P<'cx, TypeMapper<'db, 'cx>>,
) -> P<'cx, TypeMapper<'db, 'cx>> {
    let db = pool.db;
    crate::sitecount::hit("mapper", "composite");
    if let Some(IdleMapper(m)) = IdleMapper::take(pool, COMPOSITE) {
        let MapperValue::Composite { m1: ref first, m2: ref second, .. } = m.0 else {
            unreachable!()
        };
        first.set(m1);
        second.set(m2);
        return m;
    }
    TypeMapper::alloc(
        db,
        MapperValue::Composite {
            escaped: SharedCell::new(false),
            m1: SharedCell::new(m1),
            m2: SharedCell::new(m2),
        },
    )
}
