//! What an active type mapper has instantiated so far (Go `clearableMap`), and the short way for type parameters
//! (notes/perf-instantiation-steps.md).

use crate::*;

#[derive(Clone, Copy, Default)]
struct Slot<'db, 'cx> {
    id: u32,
    /// The generation that wrote the slot; a slot of another one is empty.
    generation: u32,
    value: Option<P<'cx, Type<'db, 'cx>>>,
}

/// Instantiations by the id of their type.
///
/// Every instantiation with a new mapper starts one of these and drops what it holds at its end, so `clear` writes no
/// slot: it starts a new generation, as Go's `clearableMap` does. The slots (id, generation and value side by side)
/// follow the design of ts-rattle's `ClearMap` (<https://github.com/pingdotgg/ts-rattle>, MIT, Copyright (c) 2026 T3
/// Tools Inc.; NOTICE).
#[derive(Default)]
pub struct MapperCache<'db, 'cx> {
    /// Empty, or a power of two with at least a quarter of it free.
    slots: Vec<Slot<'db, 'cx>>,
    used: usize,
    /// One less than the generation of the slots in use, so that it is 0 to begin with and no slot is in use.
    pub generation: u32,
    /// The type parameters that Go's cache holds and `slots` does not: bit `i` is the one at place `i` of
    /// `TypeMapper::map_plain`. The mapper itself knows their instantiations.
    parameters: u64,
    /// The instantiations with an alias of their own (rare).
    aliased: PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>,
}

const MIN_SLOTS: usize = 16;

impl<'db: 'cx, 'cx> MapperCache<'db, 'cx> {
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
    pub fn get(&self, t: P<'cx, Type<'db, 'cx>>) -> Option<P<'cx, Type<'db, 'cx>>> {
        if self.used == 0 {
            return None;
        }
        match self.place(t.id.0) {
            (i, true) => self.slots[i].value,
            _ => None,
        }
    }

    #[inline]
    pub fn insert(&mut self, t: P<'cx, Type<'db, 'cx>>, value: P<'cx, Type<'db, 'cx>>) {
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
    pub fn holds_parameter(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        place: usize,
        value: P<'cx, Type<'db, 'cx>>,
    ) -> bool {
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
