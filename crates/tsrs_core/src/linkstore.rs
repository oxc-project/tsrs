//! Link tables borrow the arena that owns their values. A lookup keeps its
//! original identity across growth and clearing the index leaves live handles valid.

#![forbid(unsafe_code)]

use crate::{
    ArenaPtr,
    arena::{RecordArena, RecordWriter},
};
use rustc_hash::FxHashMap;
use std::cell::RefCell;

pub struct LinkStore<'a, K, V> {
    values: RecordWriter<'a, V>,
    entries: RefCell<FxHashMap<ArenaPtr<'a, K>, ArenaPtr<'a, V>>>,
}

impl<'a, K, V> LinkStore<'a, K, V> {
    pub fn new(values: &'a RecordArena<V>) -> Self {
        Self::with_writer(values.writer())
    }

    pub fn with_writer(values: RecordWriter<'a, V>) -> Self {
        Self { values, entries: RefCell::default() }
    }

    pub fn clear(&self) {
        *self.entries.borrow_mut() = FxHashMap::default();
    }

    pub fn get(&self, key: ArenaPtr<'a, K>) -> ArenaPtr<'a, V>
    where
        V: Default + Send,
    {
        if let Some(value) = self.try_get(key) {
            return value;
        }
        let value = self.values.alloc(V::default());
        self.entries.borrow_mut().insert(key, value);
        value
    }

    pub fn has(&self, key: ArenaPtr<'a, K>) -> bool {
        self.entries.borrow().contains_key(&key)
    }

    pub fn try_get(&self, key: ArenaPtr<'a, K>) -> Option<ArenaPtr<'a, V>> {
        self.entries.borrow().get(&key).copied()
    }
}

const LINK_PAGE_SHIFT: u64 = 8;
pub const LINK_PAGE_SIZE: usize = 1 << LINK_PAGE_SHIFT;
const LINK_PAGE_MASK: u64 = LINK_PAGE_SIZE as u64 - 1;
const MAX_PAGE_COUNT: u64 = 65536;

type Page<'a, V> = Box<[Option<ArenaPtr<'a, V>>; LINK_PAGE_SIZE]>;

/// A dense index for small IDs and a sparse index for the rest. Pages
/// belong to the index. Only occupied slots allocate a value in the arena.
pub struct PagedLinkStore<'a, V> {
    values: RecordWriter<'a, V>,
    page_map: RefCell<FxHashMap<u64, Page<'a, V>>>,
    page_list: RefCell<Vec<Option<Page<'a, V>>>>,
}

impl<'a, V> PagedLinkStore<'a, V> {
    pub fn new(values: &'a RecordArena<V>) -> Self {
        Self::with_writer(values.writer())
    }

    pub fn with_writer(values: RecordWriter<'a, V>) -> Self {
        Self { values, page_map: RefCell::default(), page_list: RefCell::default() }
    }

    fn new_page() -> Page<'a, V> {
        Box::new([None; LINK_PAGE_SIZE])
    }

    pub fn get(&self, key: u64) -> ArenaPtr<'a, V>
    where
        V: Default + Send,
    {
        if let Some(value) = self.try_get(key) {
            return value;
        }
        let value = self.values.alloc(V::default());
        let page_index = key >> LINK_PAGE_SHIFT;
        let offset = (key & LINK_PAGE_MASK) as usize;
        if page_index < MAX_PAGE_COUNT {
            let mut list = self.page_list.borrow_mut();
            let index = page_index as usize;
            if index >= list.len() {
                list.resize_with(index + 1, || None);
            }
            list[index].get_or_insert_with(Self::new_page)[offset] = Some(value);
        } else {
            let mut map = self.page_map.borrow_mut();
            map.entry(page_index).or_insert_with(Self::new_page)[offset] = Some(value);
        }
        value
    }

    pub fn has(&self, key: u64) -> bool {
        self.try_get(key).is_some()
    }

    pub fn try_get(&self, key: u64) -> Option<ArenaPtr<'a, V>> {
        let page_index = key >> LINK_PAGE_SHIFT;
        let offset = (key & LINK_PAGE_MASK) as usize;
        if page_index < MAX_PAGE_COUNT {
            self.page_list.borrow().get(page_index as usize)?.as_ref()?[offset]
        } else {
            self.page_map.borrow().get(&page_index)?[offset]
        }
    }
}
