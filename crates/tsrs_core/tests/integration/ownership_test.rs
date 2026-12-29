//! Compile-time checks for both compressed and plain handles.

use std::cell::Cell;
use std::rc::Rc;

use static_assertions::{assert_impl_all, assert_not_impl_any};
use tsrs_core::arena::{
    DiagnosticRoute, GraphArena, RecordArena, RecordBatch, RecordWriter, Region, RegionAllocator,
    RegionScope, ScratchScope,
};
use tsrs_core::ptr::{PointerPair, TaggedLink};
use tsrs_core::{P, PackedSlice, PackedStr};

// Slabs can move across workers, but a reservation has one release owner.
#[cfg(compressed_ptrs)]
assert_impl_all!(tsrs_core::reserve::Chunk: Send, Sync);
#[cfg(compressed_ptrs)]
assert_not_impl_any!(tsrs_core::reserve::Chunk: Clone, Copy);

// A handle behaves like a shared borrow. Even a Send element needs Sync
// before two workers can hold copies of the same handle.
type Local = Cell<u32>;
assert_impl_all!(P<'static, u32>: Copy, Send, Sync);
assert_not_impl_any!(P<'static, Local>: Send, Sync);
assert_impl_all!(PackedStr<'static>: Clone, Send, Sync);
assert_impl_all!(PackedSlice<'static, u32>: Clone, Send, Sync);
assert_not_impl_any!(PackedSlice<'static, Local>: Send, Sync);
assert_impl_all!(PackedSlice<'static, u32, &'static u64>: Clone, Send, Sync);
assert_not_impl_any!(PackedSlice<'static, u32, &'static Local>: Send, Sync);
assert_impl_all!(PointerPair<'static, u32, u64>: Copy, Send, Sync);
assert_not_impl_any!(PointerPair<'static, Local, u64>: Send, Sync);
assert_not_impl_any!(PointerPair<'static, u32, Local>: Send, Sync);
assert_impl_all!(TaggedLink<'static, u32, u64, 2>: Copy, Send, Sync);
assert_not_impl_any!(TaggedLink<'static, Local, u64, 2>: Send, Sync);
assert_not_impl_any!(TaggedLink<'static, u32, Local, 2>: Send, Sync);

// A graph can run a worker's destructors on another thread. The graph
// owns those values, while each individual writer stays on its worker.
assert_impl_all!(GraphArena<Local>: Send, Sync);
assert_not_impl_any!(GraphArena<Rc<u32>>: Send, Sync);
assert_impl_all!(RecordArena<Local>: Send);
assert_not_impl_any!(RecordArena<Local>: Sync);
assert_not_impl_any!(RecordArena<Rc<u32>>: Send, Sync);
assert_not_impl_any!(RecordWriter<'static, u32>: Send, Sync);
// The owner may hand over uninitialized slots but cannot share or duplicate them.
assert_impl_all!(RecordBatch<'static, Local>: Send);
assert_not_impl_any!(RecordBatch<'static, u32>: Sync, Clone, Copy);
assert_not_impl_any!(RecordBatch<'static, Rc<u32>>: Send, Sync);

// Dropping a guard restores the calling thread's allocation context.
assert_impl_all!(Region: Clone, Send, Sync);
assert_not_impl_any!(RegionAllocator<'static>: Send, Sync);
assert_not_impl_any!(RegionScope: Send, Sync);
assert_not_impl_any!(ScratchScope: Send, Sync);
assert_not_impl_any!(DiagnosticRoute: Send, Sync);
