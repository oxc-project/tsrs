#![forbid(unsafe_code)]

mod jsdoc;
mod parser_1;
mod parser_2;
mod parser_3;
mod references;
mod reparser;
mod types;
mod utilities;

pub use parser_1::{
    BundledDeclarations, enable_lazy_dts, parse_eager_library, parse_isolated_entity_name,
    parse_source_file, parse_source_file_embedded, parse_source_file_keep_text,
    parse_source_file_owned,
};
pub(crate) use parser_1::{Parser, ParsingContext};
pub(crate) use types::ParseFlags;
pub use utilities::{append_jsdoc_comment_ranges, get_jsdoc_comment_ranges};
