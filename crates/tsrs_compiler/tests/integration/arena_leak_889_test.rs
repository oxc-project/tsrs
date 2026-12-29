use std::fmt::Write as _;
use std::sync::Arc;

use tsrs_compiler::{
    CompilerHost, Context, ProgramOptions, new_compiler_host, new_program, worker_pool,
};
use tsrs_core::P;
use tsrs_core::tspath::Path;
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, vfstest};

use super::isolated::in_child;

struct ParseConfigHostImpl {
    fs: Arc<dyn FS>,
}

impl ParseConfigHost for ParseConfigHostImpl {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

fn host_for<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    fs: Arc<dyn FS>,
) -> Arc<dyn CompilerHost<'db> + 'db> {
    new_compiler_host(db, "/", fs, "", None, None, None)
}

fn config_for(
    db: tsrs_compiler::ProgramDb<'_>,
    fs: Arc<dyn FS>,
) -> P<'_, tsoptions::ParsedCommandLine<'_>> {
    let host = &ParseConfigHostImpl { fs };
    let (config, diagnostics) = tsoptions::get_parsed_command_line_of_config_file(
        db,
        "/src/tsconfig.json",
        None,
        None,
        host,
        None,
    );
    assert_eq!(diagnostics, [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]);
    db.store_config(config.unwrap())
}

fn total_worker_arena_bytes() -> usize {
    worker_pool().broadcast(|_| tsrs_core::ptr::arena_used_bytes()).into_iter().sum()
}

fn make_fs(flipped: bool) -> Arc<dyn FS> {
    let mut files: Vec<(String, String)> = vec![(
        "/src/tsconfig.json".into(),
        r#"{"compilerOptions":{"noLib":true,"module":"commonjs"},"files":["index.ts"]}"#.into(),
    )];
    let mut index = String::new();
    for i in 0..64 {
        let specifier = if i == 0 && flipped { "./x0alt" } else { "./x" };
        let _ = writeln!(index, "import {{ v }} from '{specifier}{i}';");
        files.push((format!("/src/x{i}.ts"), "export const v = 1;".into()));
    }
    files.push(("/src/x0alt.ts".into(), "export const v = 2;".into()));
    files.push(("/src/index.ts".into(), index));
    Arc::new(vfstest::from_map(files, true))
}

#[test]
fn update_program_full_rebuild_uses_regions() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let test_name = "arena_leak_889_test::update_program_full_rebuild_uses_regions";
    if !in_child(test_name, &[]) {
        return;
    }

    let fs = make_fs(false);
    let mut opts = ProgramOptions::new(config_for(db, Arc::clone(&fs)), host_for(db, fs));
    opts.regions = Some(Arc::default());
    let program = new_program(db, &tsrs_compiler::Context::default(), opts).unwrap();
    let baseline = total_worker_arena_bytes();

    let mut current = program;
    for i in 0..30 {
        let flipped = i % 2 == 0;
        let host = host_for(db, make_fs(flipped));
        let (updated, _new_file, reused) = current.update_program(
            &Context::default(),
            &Path::from("/src/index.ts"),
            host,
            None,
            None,
        );
        assert!(!reused, "iteration {i} should fall back to a full rebuild");
        current = updated.unwrap();
    }

    let after = total_worker_arena_bytes();
    assert_eq!(
        after,
        baseline,
        "worker thread arenas grew by {} bytes across full rebuilds",
        after.wrapping_sub(baseline)
    );
}
