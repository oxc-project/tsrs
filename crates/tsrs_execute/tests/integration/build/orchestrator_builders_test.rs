// How many projects `tsrs -b` builds at once: Go's 4 without --fast; with --fast, a count picked from the machine
// (tsrs_compiler checkerpool.rs `fast_build_builders`). --builders and --singleThreaded override either mode, and
// --checkers alone turns the machine sizing off, so the builders stay at Go's 4.

use std::sync::Arc;
use tsrs_execute::build::orchestrator::{ApiOrchestrator, Options, Orchestrator, new_orchestrator};
use tsrs_execute::tsc::SystemRef;

fn orchestrator<'db>(db: tsrs_compiler::ProgramDb<'db>, args: &[&str]) -> Arc<Orchestrator<'db>> {
    let sys = Arc::new(tsrs_execute::sys::new_system());
    let host = tsrs_execute::execute::parse_config_host(&*sys);
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let command = Arc::new(tsrs_tsoptions::parse_build_command_line(db, &args, &host));
    new_orchestrator(db, Options { sys: SystemRef::Shared(sys), command, testing: None })
}

#[test]
fn builders_follow_go_without_fast_and_the_machine_with_it() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    // Fast mode is process-wide.
    if !crate::isolated::in_child(
        "build::orchestrator_builders_test::builders_follow_go_without_fast_and_the_machine_with_it",
    ) {
        return;
    }
    tsrs_core::fast::set_enabled(false);
    assert_eq!(orchestrator(db, &["--build"]).builder_count(), 4);
    assert_eq!(orchestrator(db, &["--build", "--builders", "3"]).builder_count(), 3);
    assert_eq!(orchestrator(db, &["--build", "--singleThreaded"]).builder_count(), 1);
    assert_eq!(orchestrator(db, &["--build", "--checkers", "2"]).builder_count(), 4);

    tsrs_core::fast::set_enabled(true);
    let cores = tsrs_core::cores::available() as i64;
    let machine = tsrs_compiler::checkerpool::fast_build_builders(cores) as usize;
    assert_eq!(orchestrator(db, &["--build"]).builder_count(), machine);
    assert_eq!(orchestrator(db, &["--build", "--builders", "3"]).builder_count(), 3);
    assert_eq!(orchestrator(db, &["--build", "--singleThreaded"]).builder_count(), 1);
    assert_eq!(orchestrator(db, &["--build", "--checkers", "2"]).builder_count(), 4);
}

#[test]
fn api_orchestrator_releases_its_inputs_and_returns_owned_diagnostics() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    // Creating a build orchestrator sets the process-wide default checker count.
    if !crate::isolated::in_child(
        "build::orchestrator_builders_test::api_orchestrator_releases_its_inputs_and_returns_owned_diagnostics",
    ) {
        return;
    }
    let sys = Arc::new(tsrs_execute::sys::new_system());
    let host = tsrs_execute::execute::parse_config_host(&*sys);
    let command = Arc::new(tsrs_tsoptions::parse_build_command_line(
        db,
        &["--singleThreaded".to_string(), "/__tsrs_missing_config__/tsconfig.json".to_string()],
        &host,
    ));
    let sys_ref = Arc::downgrade(&sys);
    let command_ref = Arc::downgrade(&command);
    let mut orchestrator = ApiOrchestrator::new(db, sys, command);
    let result = orchestrator.build(db, &tsrs_compiler::Context::default(), "", false, |view| {
        (view.code(), view.localize())
    });
    // An unchanged graph with a missing root has no build outputs to delete.
    // Subsequent clean requests should just report the same cached error.
    let ctx = tsrs_compiler::Context::default();
    let clean = orchestrator.clean(db, &ctx, "", false, |view| (view.code(), view.localize()));
    assert_eq!(clean.diagnostics, result.diagnostics);
    let diagnostic_bytes = db.config.files.local().used_bytes();
    let before = tsrs_core::ptr::reserve_stats();
    for _ in 0..32 {
        let again = orchestrator.clean(db, &ctx, "", false, |view| (view.code(), view.localize()));
        assert_eq!(again.status, clean.status);
        assert_eq!(again.diagnostics, clean.diagnostics);
        assert_eq!(again.files_to_delete, clean.files_to_delete);
    }
    assert_eq!(db.config.files.local().used_bytes(), diagnostic_bytes);
    if let Some((live, _)) = before {
        assert_eq!(tsrs_core::ptr::reserve_stats().unwrap().0, live);
    }
    drop(orchestrator);
    assert!(command_ref.upgrade().is_none());
    assert!(sys_ref.upgrade().is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|(code, text)| *code != 0 && text.contains("__tsrs_missing_config__"))
    );
}
