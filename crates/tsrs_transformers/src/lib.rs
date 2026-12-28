//! Port of `internal/transformers` (TypeScript 7): the transformer base (transformer.go, chain.go, utilities.go,
//! modifiervisitor.go), the script transformers that `compiler.getScriptTransformers` chains together
//! (`tstransforms`, `estransforms`, `moduletransforms`, `jsxtransforms`, `inliners`, one module per Go package and
//! one file per Go file; large Go files are split by line range into `<file>_N.rs`), and `Resolver`, the Rust form
//! of Go's `printer.EmitResolver` interface value.
//! The declaration transformer (`transformers/declarations`) lives in `tsrs_declarations`, which depends on this
//! crate and re-exports its base types.
//!
//! Transformer handles own their visitors and concrete state on the current thread.
//! Recursive callbacks refer weakly to their owner.

#![forbid(unsafe_code)]

pub(crate) use std::cell::{Cell, OnceCell, RefCell};
pub(crate) use std::rc::Rc;

pub(crate) use rustc_hash::{FxHashMap, FxHashSet};
pub(crate) use tsrs_ast::{self as ast, *};
pub(crate) use tsrs_checker::{
    self as checker, Checker, EmitResolver, SymbolAccessibilityResult, SymbolTracker,
};
pub(crate) use tsrs_core::collections::{MultiMap, OrderedSet, Set};
pub(crate) use tsrs_core::jsnum::{self, Number};
pub(crate) use tsrs_core::{
    CompilerOptions, ModuleKind, P, SP, ScriptTarget, alloc_slice, alloc_str, alloc_vec,
};
pub(crate) use tsrs_core::{TextRange, tspath};
pub(crate) use tsrs_printer::{self as printer, EmitContext, EmitFlags};
pub(crate) use tsrs_printer::{
    AssignedNameOptions, AutoGenerateOptions, EmitHelper, GeneratedIdentifierFlags, NameOptions,
};
pub(crate) use tsrs_scanner as scanner;

/// Go package `nodebuilder` (flags only).
pub mod nodebuilder {
    pub use tsrs_checker::{Flags, InternalFlags};
}

pub mod chain;
pub mod emithost;
pub(crate) mod modifiervisitor;
pub mod resolver;
pub mod transformer;
pub mod utilities;

pub use chain::*;
pub use emithost::*;
pub(crate) use modifiervisitor::*;
pub use resolver::*;
pub use transformer::*;
pub use utilities::*;

pub mod destructuring;

pub use destructuring::*;

pub mod estransforms;
pub mod inliners;
pub mod jsxtransforms;
pub mod moduletransforms;
pub mod tstransforms;
