//! What an active type mapper has instantiated so far (Go `clearableMap`), and the short way for type parameters
//! (notes/perf-instantiation-steps.md).

use crate::*;

#[derive(Clone, Copy, Default)]
struct Slot {
    id: u32,
    /// The generation that wrote the slot; a slot of another one is empty.
    generation: u32,
    value: Option<P<Type>>,
}

/// Instantiations by the id of their type.
///
/// Every instantiation with a new mapper starts one of these and drops what it holds at its end, so `clear` writes no
/// slot: it starts a new generation, as Go's `clearableMap` does. The slots (id, generation and value side by side)
/// follow the design of ts-rattle's `ClearMap` (<https://github.com/pingdotgg/ts-rattle>, MIT, Copyright (c) 2026 T3
/// Tools Inc.; NOTICE).
#[derive(Default)]
pub struct MapperCache {
    /// Empty, or a power of two with at least a quarter of it free.
    slots: Vec<Slot>,
    used: usize,
    /// One less than the generation of the slots in use, so that it is 0 to begin with and no slot is in use.
    pub generation: u32,
    /// The type parameters that Go's cache holds and `slots` does not: bit `i` is the one at place `i` of
    /// `TypeMapper::map_plain`. The mapper itself knows their instantiations.
    parameters: u64,
    /// The instantiations with an alias of their own (rare).
    aliased: PackedMap<CacheHashKey, P<Type>>,
}

const MIN_SLOTS: usize = 16;

impl MapperCache {
    #[inline]
    fn first(id: u32) -> usize {
        id.wrapping_mul(0x9e37_79b9).rotate_left(12) as usize
    }

    /// The place of `id` and true, or the empty place where it goes and false. The table has slots.
    #[inline]
    fn place(&self, id: u32) -> (usize, bool) {
        let mask = self.slots.len() - 1;
        let mut i = Self::first(id) & mask;
        loop {
            let slot = &self.slots[i];
            if slot.generation != self.generation + 1 {
                return (i, false);
            }
            if slot.id == id {
                return (i, true);
            }
            i = (i + 1) & mask;
        }
    }

    #[inline]
    pub fn get(&self, t: P<Type>) -> Option<P<Type>> {
        if self.used == 0 {
            return None;
        }
        match self.place(t.id.0) {
            (i, true) => self.slots[i].value,
            _ => None,
        }
    }

    #[inline]
    pub fn insert(&mut self, t: P<Type>, value: P<Type>) {
        if self.used >= self.slots.len() / 4 * 3 {
            self.grow();
        }
        let id = t.id.0;
        let (i, known) = self.place(id);
        self.slots[i] = Slot { id, generation: self.generation + 1, value: Some(value) };
        self.used += usize::from(!known);
    }

    #[cold]
    #[inline(never)]
    fn grow(&mut self) {
        let len = (self.slots.len() * 2).max(MIN_SLOTS);
        let old = std::mem::replace(&mut self.slots, vec![Slot::default(); len]);
        for slot in old {
            if slot.generation == self.generation + 1 {
                let (i, _) = self.place(slot.id);
                self.slots[i] = slot;
            }
        }
    }

    /// Whether the cache holds the type parameter `t`, whose place among the mapper's sources is `place`
    /// (`TypeMapper::map_plain`). If not, it does now.
    #[inline]
    pub fn holds_parameter(&mut self, t: P<Type>, place: usize, value: P<Type>) -> bool {
        if place < 64 {
            let bit = 1u64 << place;
            let held = self.parameters & bit != 0;
            self.parameters |= bit;
            return held;
        }
        if self.get(t).is_some() {
            return true;
        }
        self.insert(t, value);
        false
    }

    pub(crate) fn get_aliased(&self, key: &CacheHashKey) -> Option<P<Type>> {
        self.aliased.get(key)
    }

    pub(crate) fn insert_aliased(&mut self, key: CacheHashKey, value: P<Type>) {
        self.aliased.insert(key, value);
    }

    #[inline]
    pub fn clear(&mut self) {
        self.parameters = 0;
        if self.used != 0 {
            self.used = 0;
            self.generation += 1;
            if self.generation == u32::MAX {
                self.slots.fill(Slot::default());
                self.generation = 0;
            }
        }
        if !self.aliased.is_empty() {
            self.aliased.clear();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.used == 0 && self.parameters == 0 && self.aliased.is_empty()
    }
}

impl Checker {
    /// `instantiate_type` of a type parameter by a mapper that makes no type and calls nothing
    /// (`TypeMapper::is_plain`): nearly half of all instantiations.
    ///
    /// Go puts the mapper and the type on two stacks, which nothing can read before they are popped again, and the
    /// result into the mapper's cache, which then only tells whether the next one counts as an instantiation.
    #[inline(never)]
    pub(crate) fn instantiate_type_parameter(&mut self, t: P<Type>, m: P<TypeMapper>) -> P<Type> {
        if self.instantiation_stack.len() == 100 || self.instantiation_count >= 5_000_000 {
            return self.report_instantiation_limit();
        }
        if self.keyof_memo.recording {
            self.keyof_memo.record_mapper(m);
        }
        let source = crate::checker_11::get_non_distributed_type_parameter(t).unwrap();
        let (place, result) = m.map_plain(source);
        if let Some(index) = self.find_active_mapper(m) {
            // A distributed type parameter shares its place with the one that it stands for.
            let place = if source == t { place } else { usize::MAX };
            if self.active_type_mappers_caches[index].holds_parameter(t, place, result) {
                return result;
            }
        }
        self.total_instantiation_count += 1;
        self.instantiation_count += 1;
        crate::sitecount::hit("instantiation", "type parameter without the stacks");
        result
    }
}
