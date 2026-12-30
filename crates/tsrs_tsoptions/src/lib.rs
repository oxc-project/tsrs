#![forbid(unsafe_code)]

pub mod commandlineoption;
pub mod commandlineparser;
pub mod contentmappers;
#[expect(
    clippy::redundant_pub_crate,
    reason = "Build-option tables are shared with the parser within this crate."
)]
mod declsbuild;
pub mod declscompiler;
mod declstypeacquisition;
pub mod diagnostics;
pub mod enummaps;
pub mod errors;
pub mod filematcher;
pub mod namemap;
pub mod parsedbuildcommandline;
pub mod parsedcommandline;
pub mod parsedoptions;
pub mod parsinghelpers;
pub mod showconfig;
pub mod tsconfigparsing;
pub mod wildcarddirectories;

pub mod gojson;
pub mod outputpaths;

pub mod tsoptionstest;

pub use commandlineoption::*;
pub use commandlineparser::*;
pub use contentmappers::*;
pub use declscompiler::*;

pub use enummaps::*;
pub use errors::*;
pub use namemap::*;
pub use parsedbuildcommandline::*;
pub use parsedcommandline::*;
pub use parsedoptions::*;
pub use parsinghelpers::*;
pub use showconfig::*;
pub use tsconfigparsing::*;

pub type ConfigDb<'db> = &'db ConfigStorage<'db>;
pub struct ConfigStorage<'db> {
    mapper_options: std::sync::Mutex<
        rustc_hash::FxHashMap<
            tsrs_core::P<'db, tsrs_core::CompilerOptions>,
            std::sync::Weak<tsrs_core::CompilerOptions>,
        >,
    >,
    pub files: tsrs_ast::FileStorage<'db>,
    data: tsrs_core::arena::Graph<(
        (
            tsrs_core::arena::Records<TsConfigSourceFile<'db>>,
            tsrs_core::arena::Records<ExtendedConfigCacheEntry<'db>>,
        ),
        (
            tsrs_core::arena::Records<SourceOutputAndProjectReference<'db>>,
            tsrs_core::arena::Records<ParsedCommandLine<'db>>,
        ),
    )>,
}
impl<'db> std::ops::Deref for ConfigStorage<'db> {
    type Target = tsrs_ast::FileStorage<'db>;
    fn deref(&self) -> &Self::Target {
        &self.files
    }
}
impl<'db> ConfigStorage<'db> {
    pub fn count_chunks(&mut self, capacity: &tsrs_core::arena::GraphCapacity) {
        self.files.count_chunks(capacity);
        self.data.count_chunks(capacity);
    }

    pub fn store_config(
        &'db self,
        v: ParsedCommandLine<'db>,
    ) -> tsrs_core::P<'db, ParsedCommandLine<'db>> {
        self.data.writer().split().1.split().1.alloc(v)
    }
    pub fn new() -> Self {
        Self {
            mapper_options: std::sync::Mutex::default(),
            files: tsrs_ast::FileStorage::named(65536, "file"),
            data: tsrs_core::arena::Graph::named(4096, "config"),
        }
    }
}

impl Default for ConfigStorage<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'db> ConfigStorage<'db> {
    /// Hosts can outlive the graph. Preserve the original options' identity
    /// across overlapping mapper leases without pinning a closed project.
    pub fn mapper_options(
        &self,
        options: tsrs_core::P<'db, tsrs_core::CompilerOptions>,
    ) -> std::sync::Arc<tsrs_core::CompilerOptions> {
        use std::sync::{Arc, Weak};
        let mut live = self.mapper_options.lock().unwrap();
        if let Some(entry) = live.get(&options).and_then(Weak::upgrade) {
            return entry;
        }
        if live.len() == live.capacity() {
            live.retain(|_, entry| entry.strong_count() != 0);
        }
        let copy = Arc::new(options.get().clone());
        live.insert(options, Arc::downgrade(&copy));
        copy
    }
}
