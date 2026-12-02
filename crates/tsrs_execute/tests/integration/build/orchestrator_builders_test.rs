// How many projects `tsrs -b` builds at once: Go's 4 without --fast; with --fast, a count picked from the machine
// (tsrs_compiler checkerpool.rs `fast_build_builders`). --builders and --singleThreaded override either mode, and
// --checkers alone turns the machine sizing off, so the builders stay at Go's 4.

use tsrs_core::P;
use tsrs_execute::build::orchestrator::{Options, Orchestrator, new_orchestrator};
use tsrs_execute::tsc::System;

fn orchestrator(args: &[&str]) -> &'static Orchestrator {
    let sys: &'static dyn System = Box::leak(Box::new(tsrs_execute::sys::new_system()));
    let host = tsrs_execute::execute::parse_config_host(sys);
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let command = P::new(tsrs_tsoptions::parse_build_command_line(&args, host));
    new_orchestrator(Options { sys, command, testing: None })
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
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get) as i64;
    let machine = tsrs_compiler::checkerpool::fast_build_builders(cores) as usize;
    assert_eq!(orchestrator(&["--build"]).builder_count(), machine);
    assert_eq!(orchestrator(&["--build", "--builders", "3"]).builder_count(), 3);
    assert_eq!(orchestrator(&["--build", "--singleThreaded"]).builder_count(), 1);
    assert_eq!(orchestrator(&["--build", "--checkers", "2"]).builder_count(), 4);
}
