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
pub struct TypeMapper(MapperValue);

// Each variant carries the escape marker next to its discriminant. With compressed handles
// that leaves room for two handles or one handle and a ThinSlice within the 16-byte mapper.
#[repr(u8)]
enum MapperValue {
    Simple {
        escaped: tsrs_core::SharedCell<bool>,
        source: SharedCell<P<Type>>,
        target: SharedCell<P<Type>>,
    },
    // Both lengths are implicit. Keep the caller's two arrays directly, without a
    // private target descriptor. Only the target needs to fit an arena handle.
    Pair {
        escaped: tsrs_core::SharedCell<bool>,
        targets: P<[P<Type>; 2]>,
        sources: &'static [P<Type>; 2],
    },
    Array {
        escaped: tsrs_core::SharedCell<bool>,
        ordered: bool,
        targets: P<ThinSlice<P<Type>>>,
        sources: ThinSlice<P<Type>>,
    },
    ArrayToSingle {
        escaped: tsrs_core::SharedCell<bool>,
        target: P<Type>,
        sources: ThinSlice<P<Type>>,
    },
    Deferred {
        escaped: tsrs_core::SharedCell<bool>,
        data: P<DeferredTypeMapper>,
    },
    Function {
        escaped: tsrs_core::SharedCell<bool>,
        f: fn(&mut Checker, P<Type>) -> P<Type>,
    },
    Merged {
        escaped: tsrs_core::SharedCell<bool>,
        m1: SharedCell<P<TypeMapper>>,
        m2: SharedCell<P<TypeMapper>>,
    },
    Composite {
        escaped: tsrs_core::SharedCell<bool>,
        m1: SharedCell<P<TypeMapper>>,
        m2: SharedCell<P<TypeMapper>>,
    },
    Inference {
        escaped: tsrs_core::SharedCell<bool>,
        fixing: bool,
        n: P<InferenceContext>,
    },
    // A default for the last type parameter has one forward reference. Keep
    // its handle inline but preserve the array-to-single kind for comparison.
    SingleBackreference {
        escaped: tsrs_core::SharedCell<bool>,
        source: P<Type>,
        target: P<Type>,
    },
    // Conditional instantiation owns its targets. Keep this separate from
    // Pair, whose caller can observe the identity of both input slices.
    ConditionalArray {
        escaped: SharedCell<bool>,
        slots: P<ConditionalSlots>,
    },
}

const _: () = assert!(
    std::mem::size_of::<TypeMapper>() == if std::mem::size_of::<P<Type>>() == 4 { 16 } else { 24 }
);

/// A decoded mapper (the Go mapper data structs).
#[derive(Clone, Copy)]
pub enum TypeMapperData<'a> {
    Simple { source: P<Type>, target: P<Type> },
    Array { sources: &'a [P<Type>], targets: &'a [P<Type>] },
    ConditionalArray(ConditionalSnapshot<'a>),
    ArrayToSingle { sources: &'a [P<Type>], target: P<Type> },
    Deferred { data: &'a DeferredTypeMapper },
    Function { f: fn(&mut Checker, P<Type>) -> P<Type> },
    Merged { m1: P<TypeMapper>, m2: P<TypeMapper> },
    Composite { m1: P<TypeMapper>, m2: P<TypeMapper> },
    Inference { n: P<InferenceContext>, fixing: bool },
}

/// An array view can outlive a temporary mapper checkout. Copy the short
/// target list into the view so reusing its slots cannot change that view.
#[derive(Clone, Copy)]
pub struct ConditionalSnapshot<'a> {
    sources: &'a [P<Type>],
    targets: [P<Type>; 4],
}

struct ConditionalSlots {
    sources: tsrs_core::ThinSliceCell<P<Type>>,
    targets: [SharedCell<P<Type>>; 4],
}

impl ConditionalSlots {
    #[inline(never)]
    fn map(&self, t: P<Type>) -> P<Type> {
        self.sources
            .get()
            .iter()
            .position(|&source| source == t)
            .map_or(t, |i| self.targets[i].get())
    }

    fn snapshot(&self) -> ConditionalSnapshot<'_> {
        ConditionalSnapshot {
            sources: self.sources.get(),
            targets: self.targets.each_ref().map(SharedCell::get),
        }
    }
}

pub struct DeferredTypeMapper {
    sources: &'static [P<Type>],
    targets: Vec<Box<dyn Fn(&mut Checker) -> P<Type> + Send + Sync>>,
}

impl TypeMapperData<'_> {
    /// The sources and targets of an array mapper (Go `ArrayMapper`).
    #[inline]
    pub fn array_sources_targets(&self) -> Option<(&[P<Type>], &[P<Type>])> {
        match self {
            TypeMapperData::Array { sources, targets } => Some((sources, targets)),
            TypeMapperData::ConditionalArray(snapshot) => {
                Some((snapshot.sources, &snapshot.targets[..snapshot.sources.len()]))
            }
            _ => None,
        }
    }
}

impl TypeMapper {
    #[inline]
    fn alloc(value: MapperValue) -> P<Self> {
        P::new(Self(value))
    }

    /// The mapper's kind and payload. A singleton backreference borrows its inline source.
    #[inline]
    pub fn data(&self) -> TypeMapperData<'_> {
        match self.0 {
            MapperValue::Simple { ref source, ref target, .. } => {
                TypeMapperData::Simple { source: source.get(), target: target.get() }
            }
            MapperValue::Pair { sources, ref targets, .. } => {
                TypeMapperData::Array { sources, targets: targets.get() }
            }
            MapperValue::Array { sources, targets, .. } => {
                TypeMapperData::Array { sources: sources.get(), targets: targets.get().get() }
            }
            MapperValue::ConditionalArray { ref slots, .. } => {
                TypeMapperData::ConditionalArray(slots.snapshot())
            }
            MapperValue::ArrayToSingle { sources, target, .. } => {
                TypeMapperData::ArrayToSingle { sources: sources.get(), target }
            }
            MapperValue::SingleBackreference { ref source, target, .. } => {
                TypeMapperData::ArrayToSingle { sources: std::slice::from_ref(source), target }
            }
            MapperValue::Deferred { ref data, .. } => TypeMapperData::Deferred { data: data.get() },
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
    fn map_pair(sources: [P<Type>; 2], targets: P<[P<Type>; 2]>, t: P<Type>) -> P<Type> {
        if t == sources[0] {
            targets[0]
        } else if t == sources[1] {
            targets[1]
        } else {
            t
        }
    }

    /// Keep single and pair lookups inline. Decoding both array descriptors
    /// here also pushed the common cases out of line in recursive mappings.
    #[inline]
    pub(crate) fn map(&self, c: &mut Checker, t: P<Type>) -> P<Type> {
        self.map_direct(t).unwrap_or_else(|| self.map_other(c, t))
    }

    // These cases can neither read the checker stack nor invoke a user of the mapper.
    #[inline]
    pub(crate) fn map_direct(&self, t: P<Type>) -> Option<P<Type>> {
        match self.0 {
            MapperValue::Simple { ref source, ref target, .. } => {
                Some(if t == source.get() { target.get() } else { t })
            }
            MapperValue::Pair { sources, targets, .. } => {
                Some(Self::map_pair(*sources, targets, t))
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
    fn map_other(&self, c: &mut Checker, t: P<Type>) -> P<Type> {
        match self.0 {
            MapperValue::Simple { .. }
            | MapperValue::Pair { .. }
            | MapperValue::ConditionalArray { .. } => unreachable!(),
            MapperValue::SingleBackreference { source, target, .. } => {
                if t == source {
                    target
                } else {
                    t
                }
            }
            MapperValue::Array { sources, targets, ordered, .. } => {
                let sources = sources.get();
                if !ordered {
                    return sources
                        .iter()
                        .position(|&s| s == t)
                        .map_or(t, |i| targets.get().get()[i]);
                }
                match sources.binary_search_by_key(&t.id, |source| source.id) {
                    Ok(i) if sources[i] == t => targets.get().get()[i],
                    _ => t,
                }
            }
            MapperValue::ArrayToSingle { sources, target, .. } => {
                if sources.get().contains(&t) {
                    target
                } else {
                    t
                }
            }
            MapperValue::Deferred { data, .. } => {
                if let Some(result) = data
                    .sources
                    .iter()
                    .enumerate()
                    .find_map(|(i, s)| if t == *s { Some(data.targets[i](c)) } else { None })
                {
                    return result;
                }
                t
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
    pub fn map_known(&self, t: P<Type>) -> Option<P<Type>> {
        match self.0 {
            MapperValue::Simple { ref source, ref target, .. } => {
                Some(if t == source.get() { target.get() } else { t })
            }
            MapperValue::SingleBackreference { source, target, .. } => {
                Some(if t == source { target } else { t })
            }
            MapperValue::Pair { sources, targets, .. } => {
                Some(Self::map_pair(*sources, targets, t))
            }
            MapperValue::Array { sources, targets, .. } => Some(
                sources.get().iter().position(|&s| s == t).map_or(t, |i| targets.get().get()[i]),
            ),
            MapperValue::ConditionalArray { slots, .. } => Some(slots.map(t)),
            MapperValue::ArrayToSingle { sources, target, .. } => {
                Some(if sources.get().contains(&t) { target } else { t })
            }
            MapperValue::Deferred { data, .. } => (!data.sources.contains(&t)).then_some(t),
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
            | MapperValue::ConditionalArray { .. }
            | MapperValue::Array { .. } => TypeMapperKind::Array,
            MapperValue::Merged { .. } => TypeMapperKind::Merged,
            _ => TypeMapperKind::Unknown,
        }
    }

    #[inline]
    pub fn maps_this_only(&self) -> bool {
        // Only the sources matter. In particular a pair can never be a singleton.
        let sources = match self.0 {
            MapperValue::Simple { ref source, .. } => return is_this_type_parameter(source.get()),
            MapperValue::SingleBackreference { source, .. } => {
                return is_this_type_parameter(source);
            }
            MapperValue::Array { sources, .. } | MapperValue::ArrayToSingle { sources, .. } => {
                sources.get()
            }
            MapperValue::Deferred { data, .. } => data.sources,
            _ => return false,
        };
        matches!(sources, [source] if is_this_type_parameter(*source))
    }
}

/// Marks `m` escaped, with everything it references that could be recycled. Invariant: an escaped
/// mapper's children are escaped, so the walk stops at the first escaped mapper.
pub fn escape_mapper(m: P<TypeMapper>) {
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
struct IdleMapper(P<TypeMapper>);

thread_local! {
    static MAPPER_BINS: tsrs_core::arena::ReuseCache<IdleMapper> =
        const { tsrs_core::arena::ReuseCache::new() };
}

impl IdleMapper {
    #[inline]
    fn take(class: u8) -> Option<Self> {
        MAPPER_BINS.with(|bins| bins.take(class))
    }

    #[inline]
    fn keep(self, class: u8) {
        MAPPER_BINS.with(|bins| bins.keep_local(class, self.0, self));
    }
}

const SIMPLE: u8 = 0;
const MERGED: u8 = 1;
const COMPOSITE: u8 = 2;
const CONDITIONAL_ARRAY: u8 = 3;

#[inline]
pub(crate) fn recycle_mapper(m: P<TypeMapper>) {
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
    IdleMapper(m).keep(class);
}

/// Owns a temporary mapping across the recursive conditional check.
pub(crate) struct ConditionalMapper(P<TypeMapper>);

impl ConditionalMapper {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn new(sources: &'static [P<Type>], targets: &[P<Type>]) -> Self {
        Self(match sources {
            [source] => new_simple_type_mapper(*source, targets[0]),
            [_, _, ..] if sources.len() <= 4 && sources.len() == targets.len() => {
                Self::short_array(sources, targets)
            }
            _ => new_array_type_mapper(sources, tsrs_core::alloc_slice(targets)),
        })
    }

    #[cfg_attr(feature = "site-counts", track_caller)]
    fn short_array(sources: &'static [P<Type>], targets: &[P<Type>]) -> P<TypeMapper> {
        crate::sitecount::hit("mapper", "array");
        let mut values = [targets[0]; 4];
        values[..targets.len()].copy_from_slice(targets);
        if let Some(IdleMapper(m)) = IdleMapper::take(CONDITIONAL_ARRAY) {
            let MapperValue::ConditionalArray { slots, .. } = m.0 else { unreachable!() };
            slots.sources.set(sources);
            for (slot, value) in slots.targets.iter().zip(values) {
                slot.set(value);
            }
            return m;
        }
        TypeMapper::alloc(MapperValue::ConditionalArray {
            escaped: SharedCell::new(false),
            slots: P::new(ConditionalSlots {
                sources: tsrs_core::ThinSliceCell::new(sources),
                targets: values.map(SharedCell::new),
            }),
        })
    }

    #[inline]
    pub(crate) fn mapper(&self) -> P<TypeMapper> {
        self.0
    }

    #[inline]
    pub(crate) fn recycle(self) {
        let m = self.0;
        if matches!(m.0, MapperValue::ConditionalArray { .. }) {
            // Only this consuming token can return the mapper and all of
            // its slots. They were allocated together in the same region.
            if !m.escaped() && !tsrs_core::sharedgraph::frozen(&*m) {
                IdleMapper(m).keep(CONDITIONAL_ARRAY);
            }
        } else {
            recycle_mapper(m);
        }
    }
}

/// A stored mapper: `tsrs_core::SharedCell<Option<P<TypeMapper>>>` whose `new` / `set` mark the mapper escaped (`escape_mapper`).
#[derive(Default)]
#[repr(transparent)]
pub struct MapperCell(tsrs_core::SharedCell<Option<P<TypeMapper>>>);

impl MapperCell {
    #[inline]
    pub(crate) fn new(m: Option<P<TypeMapper>>) -> MapperCell {
        if let Some(m) = m {
            escape_mapper(m);
        }
        MapperCell(tsrs_core::SharedCell::new(m))
    }
    #[inline]
    pub(crate) fn get(&self) -> Option<P<TypeMapper>> {
        self.0.get()
    }
    #[inline]
    pub(crate) fn set(&self, m: Option<P<TypeMapper>>) {
        if let Some(m) = m {
            escape_mapper(m);
        }
        self.0.set(m);
    }
}

// Factory functions

impl Checker {
    /// Go free function `getMappedType(t, mapper)`; a method because mapping may need the checker.
    pub(crate) fn get_mapped_type(&mut self, t: P<Type>, mapper: P<TypeMapper>) -> P<Type> {
        mapper.map(self, get_non_distributed_type_parameter(t).unwrap())
    }

    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn combine_type_mappers(
        m1: Option<P<TypeMapper>>,
        m2: P<TypeMapper>,
    ) -> P<TypeMapper> {
        if let Some(m1) = m1 {
            return new_composite_type_mapper(m1, m2);
        }
        m2
    }

    pub(crate) fn map_type_with_composite_mapper(
        &mut self,
        t: P<Type>,
        m1: Option<P<TypeMapper>>,
        m2: P<TypeMapper>,
    ) -> P<Type> {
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
pub(crate) struct InstantiationMapper {
    root: P<TypeMapper>,
    owned: P<TypeMapper>,
}

impl InstantiationMapper {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn append(
        parent: Option<P<TypeMapper>>,
        parameter: P<Type>,
        target: P<Type>,
    ) -> Self {
        let owned =
            new_simple_type_mapper(get_non_distributed_type_parameter(parameter).unwrap(), target);
        Self { root: merge_type_mappers(parent, owned), owned }
    }

    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn compose(
        parent: Option<P<TypeMapper>>,
        parameter: P<Type>,
        target: P<Type>,
    ) -> Self {
        let owned = new_simple_type_mapper(parameter, target);
        Self { root: Checker::combine_type_mappers(parent, owned), owned }
    }

    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn prepend(source: P<Type>, target: P<Type>, parent: Option<P<TypeMapper>>) -> Self {
        let owned =
            new_simple_type_mapper(get_non_distributed_type_parameter(source).unwrap(), target);
        let root = parent.map_or(owned, |parent| new_merged_type_mapper(owned, parent));
        Self { root, owned }
    }

    /// Go newBackreferenceMapper maps the current and subsequent parameters
    /// to unknown before applying the context's non-fixing mapper.
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn for_default(
        context: P<InferenceContext>,
        index: usize,
        unknown: P<Type>,
    ) -> Self {
        let forward_inferences = &context.inferences.get()[index..];
        let owned = if let [info] = forward_inferences {
            crate::sitecount::hit("mapper", "array_to_single");
            TypeMapper::alloc(MapperValue::SingleBackreference {
                escaped: tsrs_core::SharedCell::new(false),
                source: info.type_parameter(),
                target: unknown,
            })
        } else {
            let parameters: Vec<_> =
                forward_inferences.iter().map(|i| i.type_parameter()).collect();
            new_array_to_single_type_mapper(tsrs_core::alloc_slice(&parameters), unknown)
        };
        Self { root: new_merged_type_mapper(owned, context.non_fixing_mapper().unwrap()), owned }
    }

    #[inline]
    pub(crate) fn instantiate(self, c: &mut Checker, t: P<Type>) -> P<Type> {
        let result = c.instantiate_type(t, Some(self.root));
        self.recycle();
        result
    }

    #[inline]
    pub(crate) fn constraint(self, c: &mut Checker, t: P<Type>) -> P<Type> {
        let result = c.get_conditional_type_instantiation(t, self.root, true, None);
        self.recycle();
        result
    }

    #[inline]
    pub(crate) fn conditional(
        self,
        c: &mut Checker,
        root: P<ConditionalRoot>,
        for_constraint: bool,
    ) -> P<Type> {
        let result = c.get_conditional_type(root, Some(self.root), for_constraint, None);
        self.recycle();
        result
    }

    #[inline]
    fn recycle(self) {
        if self.root != self.owned {
            recycle_mapper(self.root);
        }
        recycle_mapper(self.owned);
    }
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn new_inference_type_mapper(n: P<InferenceContext>, fixing: bool) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "inference");
    TypeMapper::alloc(MapperValue::Inference {
        escaped: tsrs_core::SharedCell::new(false),
        n,
        fixing,
    })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn new_type_mapper(
    sources: &'static [P<Type>],
    targets: &'static [P<Type>],
) -> P<TypeMapper> {
    if sources.len() == 1 {
        return new_simple_type_mapper(sources[0], targets[0]);
    }
    new_array_type_mapper(sources, targets)
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn merge_type_mappers(m1: Option<P<TypeMapper>>, m2: P<TypeMapper>) -> P<TypeMapper> {
    if let Some(m1) = m1 {
        return new_merged_type_mapper(m1, m2);
    }
    m2
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn prepend_type_mapping(
    source: P<Type>,
    target: P<Type>,
    mapper: Option<P<TypeMapper>>,
) -> P<TypeMapper> {
    let Some(mapper) = mapper else {
        return new_simple_type_mapper(get_non_distributed_type_parameter(source).unwrap(), target);
    };
    new_merged_type_mapper(
        new_simple_type_mapper(get_non_distributed_type_parameter(source).unwrap(), target),
        mapper,
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub(crate) fn append_type_mapping(
    mapper: Option<P<TypeMapper>>,
    source: P<Type>,
    target: P<Type>,
) -> P<TypeMapper> {
    let Some(mapper) = mapper else {
        return new_simple_type_mapper(get_non_distributed_type_parameter(source).unwrap(), target);
    };
    new_merged_type_mapper(
        mapper,
        new_simple_type_mapper(get_non_distributed_type_parameter(source).unwrap(), target),
    )
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_simple_type_mapper(source: P<Type>, target: P<Type>) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "simple");
    if let Some(IdleMapper(m)) = IdleMapper::take(SIMPLE) {
        let MapperValue::Simple { source: ref old_source, target: ref old_target, .. } = m.0 else {
            unreachable!()
        };
        old_source.set(source);
        old_target.set(target);
        return m;
    }
    TypeMapper::alloc(MapperValue::Simple {
        escaped: SharedCell::new(false),
        source: SharedCell::new(source),
        target: SharedCell::new(target),
    })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_array_type_mapper(
    sources: &'static [P<Type>],
    targets: &'static [P<Type>],
) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "array");
    if let Ok(sources) = <&[P<Type>; 2]>::try_from(sources)
        && let Ok(targets) = <&[P<Type>; 2]>::try_from(targets)
        && let Some(targets) = P::try_from_static(targets)
    {
        return TypeMapper::alloc(MapperValue::Pair {
            escaped: tsrs_core::SharedCell::new(false),
            sources,
            targets,
        });
    }
    let ordered = sources.len() >= 32 && sources.windows(2).all(|pair| pair[0].id < pair[1].id);
    TypeMapper::alloc(MapperValue::Array {
        escaped: tsrs_core::SharedCell::new(false),
        ordered,
        sources: ThinSlice::new(sources),
        targets: P::new(ThinSlice::new(targets)),
    })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_array_to_single_type_mapper(
    sources: &'static [P<Type>],
    target: P<Type>,
) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "array_to_single");
    TypeMapper::alloc(MapperValue::ArrayToSingle {
        escaped: tsrs_core::SharedCell::new(false),
        sources: ThinSlice::new(sources),
        target,
    })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_deferred_type_mapper(
    sources: &'static [P<Type>],
    targets: Vec<Box<dyn Fn(&mut Checker) -> P<Type> + Send + Sync>>,
) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "deferred");
    TypeMapper::alloc(MapperValue::Deferred {
        escaped: tsrs_core::SharedCell::new(false),
        data: P::new(DeferredTypeMapper { sources, targets }),
    })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_function_type_mapper(f: fn(&mut Checker, P<Type>) -> P<Type>) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "function");
    TypeMapper::alloc(MapperValue::Function { escaped: tsrs_core::SharedCell::new(false), f })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_merged_type_mapper(m1: P<TypeMapper>, m2: P<TypeMapper>) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "merged");
    if let Some(IdleMapper(m)) = IdleMapper::take(MERGED) {
        let MapperValue::Merged { m1: ref first, m2: ref second, .. } = m.0 else { unreachable!() };
        first.set(m1);
        second.set(m2);
        return m;
    }
    TypeMapper::alloc(MapperValue::Merged {
        escaped: SharedCell::new(false),
        m1: SharedCell::new(m1),
        m2: SharedCell::new(m2),
    })
}

#[cfg_attr(feature = "site-counts", track_caller)]
pub fn new_composite_type_mapper(m1: P<TypeMapper>, m2: P<TypeMapper>) -> P<TypeMapper> {
    crate::sitecount::hit("mapper", "composite");
    if let Some(IdleMapper(m)) = IdleMapper::take(COMPOSITE) {
        let MapperValue::Composite { m1: ref first, m2: ref second, .. } = m.0 else {
            unreachable!()
        };
        first.set(m1);
        second.set(m2);
        return m;
    }
    TypeMapper::alloc(MapperValue::Composite {
        escaped: SharedCell::new(false),
        m1: SharedCell::new(m1),
        m2: SharedCell::new(m2),
    })
}
