// How many projects `tsrs -b` builds at once: Go's 4 without --fast; with --fast, a count picked from the machine
// (tsrs_compiler checkerpool.rs `fast_build_builders`). --builders and --singleThreaded override either mode, and
// --checkers alone turns the machine sizing off, so the builders stay at Go's 4.

use std::sync::Arc;
use tsrs_execute::build::orchestrator::{ApiOrchestrator, Options, Orchestrator, new_orchestrator};
use tsrs_execute::tsc::SystemRef;

fn orchestrator(args: &[&str]) -> Arc<Orchestrator> {
    let sys = Arc::new(tsrs_execute::sys::new_system());
    let host = tsrs_execute::execute::parse_config_host(&*sys);
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let command = Arc::new(tsrs_tsoptions::parse_build_command_line(&args, &host));
    new_orchestrator(Options { sys: SystemRef::Shared(sys), command, testing: None })
}

#[test]
fn builders_follow_go_without_fast_and_the_machine_with_it() {
    // Fast mode is process-wide.
    if !crate::isolated::in_child(
        "build::orchestrator_builders_test::builders_follow_go_without_fast_and_the_machine_with_it",
    ) {
        return;
    }
    tsrs_core::fast::set_enabled(false);
    assert_eq!(orchestrator(&["--build"]).builder_count(), 4);
    assert_eq!(orchestrator(&["--build", "--builders", "3"]).builder_count(), 3);
    assert_eq!(orchestrator(&["--build", "--singleThreaded"]).builder_count(), 1);
    assert_eq!(orchestrator(&["--build", "--checkers", "2"]).builder_count(), 4);

    tsrs_core::fast::set_enabled(true);
    let cores = tsrs_core::cores::available() as i64;
    let machine = tsrs_compiler::checkerpool::fast_build_builders(cores) as usize;
    assert_eq!(orchestrator(&["--build"]).builder_count(), machine);
    assert_eq!(orchestrator(&["--build", "--builders", "3"]).builder_count(), 3);
    assert_eq!(orchestrator(&["--build", "--singleThreaded"]).builder_count(), 1);
    assert_eq!(orchestrator(&["--build", "--checkers", "2"]).builder_count(), 4);
}

#[test]
fn api_orchestrator_releases_its_inputs_and_returns_owned_diagnostics() {
    // Creating a build orchestrator sets the process-wide default checker count.
    if !crate::isolated::in_child(
        "build::orchestrator_builders_test::api_orchestrator_releases_its_inputs_and_returns_owned_diagnostics",
    ) {
        return;
    }
    let sys = Arc::new(tsrs_execute::sys::new_system());
    let host = tsrs_execute::execute::parse_config_host(&*sys);
    let command = Arc::new(tsrs_tsoptions::parse_build_command_line(
        &["--singleThreaded".to_string(), "/__tsrs_missing_config__/tsconfig.json".to_string()],
        &host,
    ));
    let sys_ref = Arc::downgrade(&sys);
    let command_ref = Arc::downgrade(&command);
    let mut orchestrator = ApiOrchestrator::new(sys, command);
    let result = orchestrator.build(&tsrs_compiler::Context::default(), "", false, |view| {
        (view.code(), view.localize())
    });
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
