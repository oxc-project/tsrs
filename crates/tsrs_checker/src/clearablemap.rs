//! Active mapper caches from Go checker/clearablemap.go.
//!
//! Each stack depth reuses a table across generations. There are no per-entry
//! deletes, so a probe stops at the first entry from an older generation.
#![forbid(unsafe_code)]

use crate::{CacheHashKey, P, PackedMap, Type, TypeId};

#[derive(Clone, Copy, Default)]
struct Entry<'db, 'cx> {
    id: u32,
    generation: u32,
    value: Option<P<'cx, Type<'db, 'cx>>>,
}

const _: () = assert!(size_of::<Entry>() == 8 + size_of::<P<Type>>());

#[derive(Default)]
pub struct ActiveMapperCache<'db, 'cx> {
    entries: Vec<Entry<'db, 'cx>>,
    // Preserve the whole key for aliased instantiations. Ordinary type IDs use
    // the compact table. Both reads and writes classify the actual key bits.
    wide: Option<Box<PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>>>,
    generation: u32,
    count: usize,
    shift: u32,
}

impl<'db: 'cx, 'cx> ActiveMapperCache<'db, 'cx> {
    #[inline]
    fn slot(&self, id: u32) -> usize {
        (u64::from(id).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> self.shift) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0 && self.wide.as_ref().is_none_or(|m| m.is_empty())
    }

    #[inline]
    pub fn get(&self, key: CacheHashKey) -> Option<P<'cx, Type<'db, 'cx>>> {
        if key.hi | (key.lo >> 32) != 0 {
            return self.wide.as_ref()?.get(&key);
        }
        if self.count == 0 {
            return None;
        }
        let id = key.lo as u32;
        let mask = self.entries.len() - 1;
        let mut i = self.slot(id);
        loop {
            let entry = &self.entries[i];
            if entry.generation != self.generation {
                return None;
            }
            if entry.id == id {
                return entry.value;
            }
            i = (i + 1) & mask;
        }
    }

    #[inline]
    pub fn insert(&mut self, key: CacheHashKey, value: P<'cx, Type<'db, 'cx>>) {
        if key.hi | (key.lo >> 32) != 0 {
            self.insert_wide(key, value);
            return;
        }
        let _ = self.insert_id::<true>(key.lo as u32, value);
    }

    /// For a nonrecursive mapping the caller already knows the value on a miss.
    /// Preserve a hit and return it so only misses count as instantiations.
    #[inline]
    pub fn insert_id_if_absent(
        &mut self,
        id: TypeId,
        value: P<'cx, Type<'db, 'cx>>,
    ) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.insert_id::<false>(id.0, value)
    }

    #[inline(never)]
    fn insert_wide(&mut self, key: CacheHashKey, value: P<'cx, Type<'db, 'cx>>) {
        self.wide.get_or_insert_with(Box::default).insert(key, value);
    }

    #[inline]
    fn insert_id<const REPLACE: bool>(
        &mut self,
        id: u32,
        value: P<'cx, Type<'db, 'cx>>,
    ) -> Option<P<'cx, Type<'db, 'cx>>> {
        if self.count * 4 >= self.entries.len() * 3 {
            // Preserve the table's growth schedule even on hits at the load limit.
            if !REPLACE && let Some(cached) = self.get(CacheHashKey { hi: 0, lo: u64::from(id) }) {
                return Some(cached);
            }
            self.grow();
        }
        let mask = self.entries.len() - 1;
        let mut i = self.slot(id);
        loop {
            let entry = &mut self.entries[i];
            if entry.generation != self.generation {
                *entry = Entry { id, generation: self.generation, value: Some(value) };
                self.count += 1;
                return None;
            }
            if entry.id == id {
                let old = entry.value;
                if REPLACE {
                    entry.value = Some(value);
                }
                return old;
            }
            i = (i + 1) & mask;
        }
    }

    #[cold]
    fn grow(&mut self) {
        let size = (self.entries.len() * 2).max(8);
        let old = std::mem::replace(&mut self.entries, vec![Entry::default(); size]);
        let generation = self.generation;
        self.shift = u64::BITS - size.trailing_zeros();
        self.generation = 1;
        self.count = 0;
        for entry in old {
            if entry.generation == generation {
                let _ = self.insert_id::<true>(entry.id, entry.value.unwrap());
            }
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        if let Some(wide) = &mut self.wide {
            wide.clear();
        }
        if self.count == 0 {
            return;
        }
        self.count = 0;
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.entries.fill(Entry::default());
            self.generation = 1;
        }
    }
}
