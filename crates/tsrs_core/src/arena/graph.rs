//! An owner shared by a scoped set of graph-building workers.

#![forbid(unsafe_code)]

use super::{RecordArena, RecordWriter};
use std::marker::PhantomData;
use std::sync::Mutex;
use thread_local::ThreadLocal;

/// A graph that keeps each worker's records alive after the worker exits.
///
/// Each thread writes to a distinct set of chunks. Handles borrow the
/// graph and can cross scoped threads for Sync data.
///
/// Only this type can issue writers for T. The owning marker checks the
/// destructors of T, keeps the type invariant and requires Send to move or
/// share the owner. The marker adds no lock to the allocation path.
pub struct GraphArena<T = ()> {
    workers: ThreadLocal<RecordArena>,
    first_chunk: usize,
    records: PhantomData<Mutex<T>>,
}

impl<T> GraphArena<T> {
    pub const fn new(first_chunk: usize) -> Self {
        Self { workers: ThreadLocal::new(), first_chunk, records: PhantomData }
    }

    /// A worker can cache this borrow across allocations. The allocator
    /// itself cannot be sent to another thread.
    #[inline]
    pub fn local(&self) -> &RecordArena {
        self.workers.get_or(|| RecordArena::new(self.first_chunk))
    }

    #[inline]
    pub fn writer(&self) -> RecordWriter<'_, T> {
        RecordWriter { arena: &self.local().storage.arena, records: PhantomData }
    }
}
