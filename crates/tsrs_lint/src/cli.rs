//! The headless command line shared by `tsrs-lint` and `tsrs --lint`: oxlint runs `<binary> headless [flags]` with the
//! payload on stdin and reads protocol frames from stdout.

use std::io::{self, Read, Write};

use crate::{engine, incremental, payload, protocol};

/// Runs [`run`] on stdin and stdout on a thread with a large stack (checking recurses deeply), as both binaries do.
///
/// Enables the fast preset unless `TSRS_FAST=0`.
/// `args` excludes the program name (and `--lint`). Returns the exit status.
pub fn main(args: Vec<String>) -> i32 {
    tsrs_core::allocator::huge_pages_for_lint();
    tsrs_core::fast::set_enabled(std::env::var_os("TSRS_FAST").is_none_or(|value| value != "0"));
    // Leaf files are freed once linted, as the CLI's `--noEmit` check frees them once checked (`TSRS_FREE_LEAVES`).
    // Process-wide, so it is turned on here and not in `run`, which tests call next to programs of other kinds. The
    // thread budget stands in for the checker count: the programs of a request share it.
    let leaves = tsrs_compiler::leaf_settings_from_env(engine::thread_budget());
    if leaves.mode != tsrs_compiler::LeafMode::Off
        && let Ok(cwd) = std::env::current_dir()
    {
        tsrs_compiler::enable_file_regions(leaves, &cwd.to_string_lossy());
    }
    let result = std::thread::Builder::new()
        .name("tsrs-lint".into())
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            run_with_mode(
                args,
                &mut io::stdin().lock(),
                &mut io::BufWriter::new(tsrs_core::stdout::StdoutWriter::new()),
                std::env::var_os("TSRS_ARENA_POISON").is_none_or(|value| value == "0"),
                true,
            )
        });
    match result {
        Ok(thread) => {
            if let Ok(code) = thread.join() {
                if let Some(line) = tsrs_compiler::leaf_stats_report() {
                    eprint!("{line}");
                }
                code
            } else {
                eprintln!("tsrs-lint panicked");
                1
            }
        }
        Err(error) => {
            eprintln!("could not start tsrs-lint: {error}");
            1
        }
    }
}

/// Parses `headless [--fix] [--fix-suggestions] [--runExternalCode] [--incremental] [--build-info-dir <directory>]
/// [--debug timings]`.
///
/// Reads the payload from `input`, lints it from the current directory and writes the frames to `output`. Returns
/// the exit status.
pub fn run(
    args: impl IntoIterator<Item = String>,
    input: &mut dyn Read,
    output: &mut dyn Write,
) -> i32 {
    run_with_mode(args, input, output, false, false)
}

fn run_with_mode(
    args: impl IntoIterator<Item = String>,
    input: &mut dyn Read,
    output: &mut dyn Write,
    one_shot: bool,
    is_main: bool,
) -> i32 {
    let mut options = engine::Options {
        suppress_program_diagnostics: std::env::var(
            "OXLINT_TSGOLINT_DANGEROUSLY_SUPPRESS_PROGRAM_DIAGNOSTICS",
        )
        .is_ok_and(|value| value == "true"),
        // oxlint runs `<path> headless` with flags of its own, so `--runExternalCode` has an environment form.
        run_external_code: std::env::var("TSRS_LINT_RUN_EXTERNAL_CODE")
            .is_ok_and(|value| value == "1"),
        ..Default::default()
    };
    let mut headless = false;
    let mut incremental = false;
    let mut build_info_directory = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "headless" | "--headless" => headless = true,
            "-fix" | "--fix" => options.fix = true,
            "-fix-suggestions" | "--fix-suggestions" => options.fix_suggestions = true,
            "-runExternalCode" | "--runExternalCode" => options.run_external_code = true,
            "-incremental" | "--incremental" => incremental = true,
            "-build-info-dir" | "--build-info-dir" => {
                build_info_directory = args.next();
                if build_info_directory.is_none() {
                    eprintln!("--build-info-dir requires a directory");
                    return 1;
                }
            }
            "-debug" | "--debug" => {
                if args.next().as_deref() == Some("timings") {
                    options.debug_timings = true;
                } else {
                    eprintln!("--debug requires timings");
                    return 1;
                }
            }
            "--help" | "-h" => {
                eprintln!(
                    "Usage: tsrs-lint headless [--fix] [--fix-suggestions] [--runExternalCode] [--incremental] [--build-info-dir <directory>] [--debug timings]"
                );
                return 0;
            }
            _ => {
                eprintln!("unknown option: {arg}");
                return 1;
            }
        }
    }
    if !headless {
        eprintln!("tsrs-lint requires headless");
        return 1;
    }
    let result = (|| {
        let cwd =
            std::env::current_dir().map_err(|e| format!("error getting current directory: {e}"))?;
        let cwd = cwd.to_string_lossy();
        let incremental = incremental::Settings::new(incremental, build_info_directory, &cwd);
        if is_main && incremental.is_some() {
            // `tsrs --lint` has named its commit. The standalone program cannot (`identify_by_executable`), and without
            // a name it would reuse no results. Not in `run`, whose caller may be a library that another program loads.
            // Before the wait for the client's request, as another build can replace the executable meanwhile.
            tsrs_incremental::identify_by_executable();
        }
        let mut text = String::new();
        input.read_to_string(&mut text).map_err(|e| format!("error reading from stdin: {e}"))?;
        let payload = payload::deserialize_payload(&text)
            .map_err(|e| format!("error parsing config: {e}"))?;
        if one_shot {
            engine::run_one_shot(&payload, options, &cwd, incremental, output)
        } else {
            engine::run_incremental(&payload, options, &cwd, incremental, output)
        }
        .map_err(|e| format!("error running linter: {e}"))
    })();
    let code = match result {
        Ok(()) => 0,
        Err(error) => {
            if let Err(write_error) = protocol::write_error(output, &error) {
                eprintln!("could not write error: {write_error}");
            }
            1
        }
    };
    if let Err(error) = output.flush() {
        eprintln!("could not flush output: {error}");
        return 1;
    }
    code
}
