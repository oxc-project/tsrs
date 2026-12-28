#![forbid(unsafe_code)]

//! Binary AST codec of the TypeScript native API: a port of the pinned `microsoft/TypeScript`
//! `tsc/internal/api/encoder` package (commit in the workspace `Cargo.toml`), byte-compatible with the pinned
//! JavaScript client (`packages/typescript/src/api/node`). See `README.md` for the contract and coverage.
//!
//! Portions are derived from the TypeScript project (Apache-2.0, see the repository `NOTICE`).

pub mod decoder;
pub mod encoder;
pub mod format;
mod generated;
pub mod handle;
mod index;
mod leased;
pub(crate) mod msgpack;
pub mod positionmap;
pub(crate) mod stringtable;
mod symbol_index;

pub use leased::{LeasedSource, LeasedSymbol, OriginalNode};
pub use symbol_index::{compare_file_symbols, file_symbol_id, source_file_symbol};

pub use decoder::{
    DecodeError, DecodedNode, DecodedPrint, DecodedView, decode_nodes, decode_source_file,
};
pub use encoder::{
    CachedNodeIndexTable, EncodeError, NodeIndexError, NodeIndexTable, NodeView,
    build_node_index_table, encode_node, encode_source_file, set_source_file_id,
    set_source_file_lease, source_file_hash, source_file_hash_into,
};
pub use format::PROTOCOL_VERSION;
pub use handle::{
    NodeHandleError, ParsedNodeHandle, node_handle, parse_node_handle, resolve_node_index,
};
