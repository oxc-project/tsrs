use std::sync::Arc;

use tsrs_ast::{SourceFile, SourceFileParseOptions};
use tsrs_compiler::Program;
use tsrs_core::context::Context;
use tsrs_core::tspath::Path;
use tsrs_core::{P, ScriptKind};
use tsrs_module::packagejson::InfoCacheEntry;
use tsrs_module::{ResolutionHost, ResolverOptions};
use tsrs_vfs::{FS, vfstest};

use tsrs_ls::autoimport::aliasresolver::new_alias_resolver;
use tsrs_ls::autoimport::registry::{ProjectID, RegistryCloneHost};

// aliasresolver_crash_test.go:20
struct FakeCloneHost {
    fs: Arc<dyn FS>,
}

impl ResolutionHost<'_> for FakeCloneHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

impl<'db> RegistryCloneHost<'db> for FakeCloneHost {
    fn shared_fs(&self) -> Arc<dyn FS> {
        Arc::clone(&self.fs)
    }
    fn get_default_project(&self, _path: &Path) -> (Option<ProjectID>, Option<Arc<Program<'db>>>) {
        (None, None)
    }
    fn get_program_for_project(&self, _project_id: &ProjectID) -> Option<Arc<Program<'db>>> {
        None
    }
    fn get_package_json(&self, _file_name: &str) -> Arc<InfoCacheEntry> {
        // Go returns nil; nothing in this test asks for a package.json.
        panic!("unexpected GetPackageJson")
    }
    fn get_source_file(&self, _file_name: &str, _path: &Path) -> Option<P<'db, SourceFile<'db>>> {
        None
    }
    fn dispose(&self) {}
}

// aliasresolver_crash_test.go:41
// Regression test for microsoft/typescript-go#4322.
//
// During auto-import export extraction, the checker is built on top of an
// aliasResolver standing in for a real program. This file has a type error, and
// extracting exports should still complete without crashing.
#[test]
fn test_alias_resolver_get_diagnostics_does_not_panic() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let file_name = "/pkg/index.ts";
    let text =
        "declare function f(arg: { a: string }): () => void;\nexport const x = f({ a: 1 });\n";

    let fs = vfstest::from_map([(file_name, text)], true /*useCaseSensitiveFileNames*/);
    let host = Arc::new(FakeCloneHost { fs: Arc::new(fs) });

    let source_file = tsrs_parser::parse_source_file(
        db,
        SourceFileParseOptions {
            file_name: file_name.to_string(),
            path: Path::new(file_name.to_string()),
            ..Default::default()
        },
        text,
        ScriptKind::TS,
    );
    tsrs_binder::bind_source_file(source_file);

    let host_lifetime = Arc::downgrade(&host);
    let resolver = Arc::new(tsrs_module::new_resolver(
        db,
        ResolverOptions::with_host(
            tsrs_module::ResolverHost::Shared(Arc::<FakeCloneHost>::clone(&host)),
            tsrs_core::empty_compiler_options(),
        ),
    ));
    let r = new_alias_resolver(
        db,
        vec![source_file],
        rustc_hash::FxHashMap::default(),
        host,
        resolver,
        Arc::new(|f: &str| Path::from(f)),
        Box::new(|_, _| {}),
    );
    let r = Arc::new(r);

    let mut ch = tsrs_checker::new_checker(&db.checker, r);

    // Type-checking this file's diagnostics must not panic.
    ch.get_diagnostics_exported(&Context::background(), source_file);
    assert!(host_lifetime.upgrade().is_some());
    drop(ch);
    assert!(host_lifetime.upgrade().is_none());
}
