mod jsdoc;
mod parser_1;
mod parser_2;
mod parser_3;
mod references;
mod reparser;
mod types;
mod utilities;

pub(crate) use parser_1::{Parser, ParsingContext};
pub use parser_1::{
    enable_lazy_dts, parse_isolated_entity_name, parse_source_file, parse_source_file_embedded,
    parse_source_file_keep_text, parse_source_file_owned, parse_source_file_static,
};
pub(crate) use types::ParseFlags;
pub use utilities::{append_jsdoc_comment_ranges, get_jsdoc_comment_ranges};
