//! An owner shared by a scoped set of graph-building workers.

#![forbid(unsafe_code)]

use super::{RecordArena, Records, Writer};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use thread_local::ThreadLocal;

/// Cumulative bytes of arena chunks acquired by a group of graphs.
/// Only chunk growth touches the counter. Worker cursors stay private.
#[derive(Clone, Default)]
pub struct GraphCapacity(Arc<AtomicUsize>);

impl GraphCapacity {
    pub(super) fn add(&self, bytes: usize) {
        // Relaxed: this estimate does not publish any graph data.
        self.0.fetch_add(bytes, Ordering::Relaxed);
    }
    pub fn bytes(&self) -> usize {
        // Relaxed: a concurrent allocation may count towards the next cycle.
        self.0.load(Ordering::Relaxed)
    }
}

pub type GraphArena<T = ()> = Graph<Records<T>>;

/// A graph that keeps each worker's records alive after the worker exits.
///
/// Each thread writes to a distinct set of chunks. Handles borrow the
/// graph and can cross scoped threads for Sync data.
///
/// Workers share ownership of the typed records and use private cursors
/// for append-only allocations.
pub struct Graph<T> {
    private: OnceLock<Box<ThreadLocal<RecordArena>>>,
    buffer: Option<GraphBuffer>,
    first_chunk: usize,
    label: &'static str,
    mode: super::SlabMode,
    process: OnceLock<()>,
    measured: Option<GraphCapacity>,
    records: OnceLock<Box<T>>,
}

impl<T> Graph<T> {
    pub const fn new(first_chunk: usize) -> Self {
        Self::named(first_chunk, "")
    }

    /// Group the worker chunks under this label in `TSRS_MEM_SPLIT` reports.
    pub const fn named(first_chunk: usize, label: &'static str) -> Self {
        Self {
            label,
            mode: super::SlabMode::Small,
            private: OnceLock::new(),
            buffer: None,
            first_chunk,
            process: OnceLock::new(),
            measured: None,
            records: OnceLock::new(),
        }
    }

    /// Include this graph's private storage in the count, starting
    /// with the first worker. Shared buffers belong to several graphs.
    pub fn count_chunks(&mut self, capacity: &GraphCapacity) {
        assert!(self.private.get().is_none(), "graph already has workers");
        self.measured = Some(capacity.clone());
    }

    /// A static graph has no Drop call. Avoid queues of destructors that will
    /// never run. On Linux, large chunks of the default compressed graph
    /// also request huge pages. Both policies apply only to new workers.
    pub fn process_lifetime(&'static self) {
        assert!(self.buffer.is_none(), "a graph buffer can outlive its private records");
        let _ = self.process.set(());
    }

    /// Keep a replaceable syntax graph off the worker's shared slabs.
    /// Otherwise a few long-lived chunks can pin most of a retired graph.
    pub fn independent(first_chunk: usize, label: &'static str) -> Self {
        Self {
            mode: if cfg!(compressed_ptrs) {
                super::SlabMode::Independent
            } else {
                super::SlabMode::Small
            },
            ..Self::named(first_chunk, label)
        }
    }

    /// Match the lifetime policy of a related graph. Each retains its
    /// own worker table, capacity counter and allocation records.
    pub fn peer<U>(&self, first_chunk: usize, label: &'static str) -> Graph<U> {
        Graph { mode: self.mode, ..Graph::named(first_chunk, label) }
    }

    /// A worker can cache this borrow across allocations. The allocator
    /// itself cannot be sent to another thread.
    #[inline]
    pub fn local(&self) -> &RecordArena {
        match &self.buffer {
            Some(buffer) => buffer.workers.get_or(|| RecordArena::new(self.first_chunk)),
            None => self.private(),
        }
    }

    // A buffered graph with no typed allocations never constructs a second
    // worker table. An ordinary graph uses one table for both kinds of record.
    #[inline]
    fn private(&self) -> &RecordArena {
        self.private.get_or_init(Default::default).get_or(|| {
            new_worker(
                self.first_chunk,
                self.label,
                self.process.get().is_some(),
                self.mode,
                self.measured.as_ref(),
            )
        })
    }

    #[inline]
    pub fn writer(&self) -> Writer<'_, T>
    where
        T: Default,
    {
        Writer {
            arena: &self.private().storage.arena,
            records: self.records.get_or_init(Default::default),
        }
    }
}

// Keep the exceptional path for a thread's first allocation out of the
// common path that looks up an existing worker.
#[cold]
#[inline(never)]
fn new_worker(
    first_chunk: usize,
    label: &'static str,
    process: bool,
    mode: super::SlabMode,
    measured: Option<&GraphCapacity>,
) -> RecordArena {
    #[cfg(all(compressed_ptrs, target_os = "linux"))]
    let mode =
        if process && mode == super::SlabMode::Small { super::SlabMode::Process } else { mode };
    let mut records = RecordArena::with_mode(first_chunk, mode);
    let arena = &mut records.storage.arena;
    if !label.is_empty() && crate::memsplit::enabled() {
        arena.graph = Some(crate::memsplit::GraphWorker::new(
            label,
            arena.start.get().addr(),
            arena.capacity(),
        ));
    }
    if let Some(capacity) = measured {
        capacity.add(arena.capacity());
        arena.measured = Some(capacity.clone());
    }
    arena.track_drops = !process;
    records
}

/// A batch of short-lived graphs can share chunks for dropless records and
/// owned buffers.
///
/// Allocation is append-only until the last graph and buffer
/// are gone. Start a new batch periodically to bound the working set.
///
/// Handles still borrow the individual graph. Records with borrowed
/// destructors always go through its private writer, so the buffer can
/// outlive every borrow used by the batch.
#[derive(Clone)]
pub struct GraphBuffer {
    workers: Arc<ThreadLocal<RecordArena>>,
    first_chunk: usize,
}

impl GraphBuffer {
    pub fn new(first_chunk: usize) -> Self {
        Self { workers: Arc::default(), first_chunk: super::scratch_batch_size(first_chunk) }
    }

    pub fn graph<T>(&self) -> GraphArena<T> {
        self.graph_with_records()
    }
    pub fn graph_with_records<S>(&self) -> Graph<S> {
        Graph { buffer: Some(self.clone()), ..Graph::new(self.first_chunk) }
    }
}
