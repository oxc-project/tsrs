#![deny(unsafe_code)]

pub mod allocator;
#[expect(unsafe_code, reason = "owns raw slabs and runs typed destructors")]
pub mod arena;
#[expect(unsafe_code, reason = "implements checked projections and compressed arena borrows")]
pub mod ptr;
#[cfg(compressed_ptrs)]
#[expect(unsafe_code, reason = "manages the virtual address reservation with OS calls")]
pub mod reserve;
pub mod scoped;
/// Whether `P<T>` is a 32-bit handle (`cfg(compressed_ptrs)`, see build.rs) rather than a reference.
pub const COMPRESSED_PTRS: bool = cfg!(compressed_ptrs);
/// True on targets that cannot start threads (wasm32 without atomics, such as `wasm32-wasip1`, where
/// `std::thread::spawn` returns `Unsupported`).
///
/// It gates every place that would spawn even in a single-threaded run: the rayon worker pool runs on the
/// calling thread, `Program::single_threaded()` is always true, the driver forces `--singleThreaded` for tsc
/// and `tsc -b`, and `tsc -b` builds and reports on the calling thread. False on native targets, where the
/// branches it guards fold away.
pub const NO_THREADS: bool = cfg!(all(target_family = "wasm", not(target_feature = "atomics")));
pub use ptr::{
    ArenaPtr, OptionSliceCell, OptionThinSliceCell, P, PKey, PSliceCell, PackedSlice, PackedStr,
    PackedText, SP, SliceCell, ThinSlice, ThinSliceCell, alloc, alloc_slice, alloc_str, alloc_vec,
};

pub mod frozen;
pub use frozen::{FrozenCell, FrozenRef, FrozenRefMut, OwnedCell, SharedCell};

pub mod collections;
pub mod compat;
pub mod cores;
pub mod debug;
pub mod fast;
pub mod festats;
pub mod glob;
pub mod gocompat;
pub mod goslices;
pub mod jsnum;
pub mod json;
pub mod lazymembers;
pub mod memsplit;
pub mod phases;
pub mod runslots;
pub mod semver;
pub mod sharedgraph;
pub mod sigmask;
pub mod stdout;
pub mod stringutil;
pub mod tspath;
pub mod utf8;

pub mod bfs;
mod binarysearch;
mod buildoptions;
pub mod compileroptions;
pub mod context;
#[path = "core.rs"]
pub mod core_go;
mod languagevariant;
pub mod linkstore;
mod nodemodules;
pub mod pattern;
mod projectreference;
mod scriptkind;
mod stack;
pub mod text;
mod textchange;
mod tristate;
mod typeacquisition;
mod version;
mod workgroup;

pub use bfs::*;
pub use binarysearch::*;
pub use buildoptions::*;
pub use compileroptions::*;
pub use context::*;
pub use core_go::*;
pub use languagevariant::*;
pub use linkstore::*;
pub use nodemodules::*;
pub use pattern::*;
pub use projectreference::*;
pub use scriptkind::*;
pub use stack::*;
pub use text::*;
pub use textchange::*;
pub use tristate::*;
pub use typeacquisition::*;
pub use version::*;
pub use workgroup::*;
