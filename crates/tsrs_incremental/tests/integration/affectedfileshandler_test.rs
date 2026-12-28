// affectedfileshandler_internal_test.go. Go calls the handler directly; tsrs's handler is private to the crate, so
// these tests run the same builds through the incremental program and observe the handler's work in its testing data:
// which files' semantic diagnostics were refreshed and how each file's signature was updated.

use std::sync::Arc;

use tsrs_compiler::{Context, ProgramOptions, new_compiler_host};
use tsrs_core::tspath::Path;
use tsrs_incremental::emit::{EmitOptions, ProgramLike};
use tsrs_incremental::{
    Program, SemanticDiagnosticsState, SignatureUpdateKind, create_host, new_build_info_reader,
    new_program, read_build_info_program,
};
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, bundled, vfstest};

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

// affectedfileshandler_internal_test.go:18
fn build_test_program<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    fs: &Arc<dyn FS>,
) -> Arc<Program<'db>> {
    let host = new_compiler_host(db, "/", Arc::clone(fs), &bundled::lib_path(), None, None, None);
    let config_host = ConfigHost { fs: Arc::clone(fs) };
    let (config, diagnostics) = tsoptions::get_parsed_command_line_of_config_file(
        db,
        "/tsconfig.json",
        None,
        None,
        &config_host,
        None,
    );
    assert_eq!(diagnostics.len(), 0);
    let config = db.store_config(config.unwrap());
    let old =
        read_build_info_program(db, config, &*new_build_info_reader(Arc::clone(&host)), &*host);
    new_program(
        tsrs_compiler::new_program(
            db,
            &tsrs_compiler::Context::default(),
            ProgramOptions::new(config, Arc::clone(&host)),
        )
        .unwrap(),
        old,
        create_host(host),
        None,
        true,
    )
}

// affectedfileshandler_internal_test.go:27
fn build_and_emit_test_program(fs: &Arc<dyn FS>) {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let ctx = Context::default();
    let program = build_test_program(db, fs);
    assert_eq!(program.get_semantic_diagnostics(&ctx, None).len(), 0);
    assert_eq!(program.emit(&ctx, EmitOptions::default()).unwrap().diagnostics.len(), 0);
}

fn test_fs(files: &[(&str, &str)]) -> Arc<dyn FS> {
    Arc::new(bundled::wrap_fs(vfstest::from_map(files.iter().map(|&(k, v)| (k, v)), true)))
}

// affectedfileshandler_internal_test.go:34. a.ts and b.ts change, b.ts imports a.ts and declares a global, so walking
// the files that reference a.ts computes b.ts's signature before b.ts itself is looked at as a changed file. b.ts must
// still count as a changed file whose signature changed: its global declarations make every file affected.
#[test]
fn update_shape_signature_cached_result() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    if !bundled::EMBEDDED {
        return;
    }
    let fs = test_fs(&[
        (
            "/tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"skipLibCheck":true}}"#,
        ),
        ("/a.ts", "export const a = 1;"),
        (
            "/b.ts",
            r#"import { a } from "./a"; export const b = a; declare global { interface Window { fromB: string; } }"#,
        ),
        ("/c.ts", "export const c = window.fromB;"),
        ("/d.ts", r#"import { b } from "./b"; export const d = 2;"#),
    ]);
    build_and_emit_test_program(&fs);
    // A rebuild replaces the version-based signatures of a, b and d with computed ones.
    fs.append_file("/a.ts", "\n// edit\n").unwrap();
    build_and_emit_test_program(&fs);

    fs.write_file("/a.ts", r#"export const a = "changed";"#).unwrap();
    fs.append_file("/b.ts", "\n// edit\n").unwrap();
    let program = build_test_program(db, &fs);
    assert_eq!(program.snapshot.changed_files_set.size(), 2);
    let ctx = Context::default();
    assert_eq!(program.get_semantic_diagnostics(&ctx, None).len(), 0);

    let kind = |name: &str| program.testing_updated_signature_kind(&Path::from(name));
    assert_eq!(kind("/b.ts"), Some(SignatureUpdateKind::ComputedDts));
    assert_eq!(kind("/d.ts"), Some(SignatureUpdateKind::ComputedDts));
    // c.ts imports nothing: it gets a computed declaration signature only when b.ts's change marks every file affected.
    // Reached only through b.ts's global scope while a.ts's change is handled, it keeps its version as signature.
    assert_eq!(
        kind("/c.ts"),
        Some(SignatureUpdateKind::ComputedDts),
        "global-scope invalidation must not depend on which traversal computed the signature"
    );
    assert_eq!(
        program.testing_semantic_diagnostics_state(&Path::from("/c.ts")),
        SemanticDiagnosticsState::Refreshed
    );
}

// affectedfileshandler_internal_test.go:71
#[test]
fn collect_files_affected_by_changed_default_library() {
    const LIB_PATH: &str = "/node_modules/@typescript/lib-dom/index.d.ts";

    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    if !bundled::EMBEDDED {
        return;
    }
    let fs = test_fs(&[
        (
            "/tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"lib":["es5","dom"],"libReplacement":true}}"#,
        ),
        (LIB_PATH, "interface DOMInterface { value: string; }"),
        ("/a.ts", "export const a = 1;"),
    ]);
    build_and_emit_test_program(&fs);

    fs.write_file(LIB_PATH, "interface DOMInterface { value: number; }").unwrap();
    let program = build_test_program(db, &fs);
    let lib = program.get_program().get_source_file(LIB_PATH).unwrap();
    assert!(program.get_program().is_source_file_default_library(lib.path()));
    assert_eq!(program.snapshot.changed_files_set.size(), 1);
    let ctx = Context::default();
    assert_eq!(program.get_semantic_diagnostics(&ctx, None).len(), 0);

    // The library's change affects every other file, so a.ts is rechecked and its declaration signature computed.
    let a = Path::from("/a.ts");
    assert_eq!(program.testing_updated_signature_kind(&a), Some(SignatureUpdateKind::ComputedDts));
    assert_eq!(program.testing_semantic_diagnostics_state(&a), SemanticDiagnosticsState::Refreshed);
    assert_eq!(
        program.testing_updated_signature_kind(lib.path()),
        Some(SignatureUpdateKind::UsedVersion)
    );
}
