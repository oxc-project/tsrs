// The incremental emit (emitfileshandler.rs) emits the affected files with one `emit_each_file` per kind of emit; each
// file's result must still be its own, as with Go's per-file emits.

use std::sync::{Arc, Mutex};

use tsrs_compiler::{CompilerHost, Context, ProgramOptions, new_compiler_host, new_program};
use tsrs_core::P;
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, vfstest};

use tsrs_incremental::emit::{EmitOptions, ProgramLike, WriteFileData};

struct ConfigHost {
    fs: Arc<dyn FS>,
}

impl ParseConfigHost for ConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

const FILES: [(&str, &str); 4] = [
    (
        "/src/tsconfig.json",
        r#"{ "compilerOptions": { "incremental": true, "declaration": true, "target": "es2015", "types": [], "outDir": "/out", "tsBuildInfoFile": "/out/tsconfig.tsbuildinfo" } }"#,
    ),
    ("/src/a.ts", "export const a = 1;\n"),
    ("/src/b.ts", "import { a } from './a';\nexport const b = a + 1;\n"),
    // A declaration emit error (TS4094), reported by c.ts's emit only.
    ("/src/c.ts", "export const c = class { private p = 1; };\n"),
];

fn compiler_host<'db>(db: tsrs_compiler::ProgramDb<'db>) -> Arc<dyn CompilerHost<'db> + 'db> {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(FILES.iter().map(|&(k, v)| (k, v)), true));
    new_compiler_host(db, "/", fs, "", None, None, None)
}

fn config(db: tsrs_compiler::ProgramDb<'_>) -> P<'_, tsoptions::ParsedCommandLine<'_>> {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(FILES.iter().map(|&(k, v)| (k, v)), true));
    let host: &'static ConfigHost = Box::leak(Box::new(ConfigHost { fs }));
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

// Emits with `emit` and returns the written files (without the build info), sorted by name, and the codes and files
// of the emit diagnostics.
fn written_files<'db>(
    emit: impl FnOnce(
        &(dyn Fn(&str, &str, &mut WriteFileData<'db>) -> Result<(), String> + Sync),
    ) -> Vec<(i32, String)>,
) -> (Vec<(String, String)>, Vec<(i32, String)>) {
    let written = Mutex::new(Vec::new());
    let write_file = |name: &str, text: &str, _: &mut WriteFileData| -> Result<(), String> {
        written.lock().unwrap().push((name.to_string(), text.to_string()));
        Ok(())
    };
    let mut diagnostics = emit(&write_file);
    diagnostics.sort();
    let mut written = written.into_inner().unwrap();
    written.retain(|(name, _)| !name.ends_with(".tsbuildinfo"));
    written.sort();
    (written, diagnostics)
}

fn codes_and_files<'db>(diagnostics: &[P<'db, tsrs_ast::Diagnostic<'db>>]) -> Vec<(i32, String)> {
    diagnostics
        .iter()
        .map(|d| (d.code(), d.file().map_or_default(|f| f.file_name().to_string())))
        .collect()
}

#[test]
fn incremental_emit_matches_a_plain_emit_file_by_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let ctx = Context::default();
    let plain = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config(db), compiler_host(db)),
    )
    .unwrap();
    let (plain_files, plain_diagnostics) = written_files(|write_file| {
        let result = plain
            .emit(&ctx, &EmitOptions { write_file: Some(write_file), ..Default::default() })
            .unwrap();
        codes_and_files(&result.diagnostics)
    });

    let host = compiler_host(db);
    let incremental = tsrs_incremental::new_program(
        new_program(
            db,
            &tsrs_compiler::Context::default(),
            ProgramOptions::new(config(db), Arc::clone(&host)),
        )
        .unwrap(),
        None,
        tsrs_incremental::create_host(host),
        None,
        false,
    );
    let (files, diagnostics) = written_files(|write_file| {
        let result = incremental
            .emit(&ctx, EmitOptions { write_file: Some(write_file), ..Default::default() })
            .unwrap();
        codes_and_files(&result.diagnostics)
    });

    assert_eq!(
        files.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), // c.d.ts has an error, so it is not written.
        ["/out/a.d.ts", "/out/a.js", "/out/b.d.ts", "/out/b.js", "/out/c.js"]
    );
    assert_eq!(files, plain_files);
    assert_eq!(diagnostics, plain_diagnostics);
    assert_eq!(
        diagnostics.iter().map(|(code, file)| (*code, file.as_str())).collect::<Vec<_>>(),
        [(4094, "/src/c.ts")]
    );
    // The emit diagnostics are kept for the file that reported them only.
    let mut kept = incremental.snapshot.emit_diagnostics_per_file.keys();
    kept.sort();
    assert_eq!(kept.iter().map(tsrs_core::tspath::Path::as_str).collect::<Vec<_>>(), ["/src/c.ts"]);
}
