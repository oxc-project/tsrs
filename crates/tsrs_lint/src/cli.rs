//! The headless command line shared by `tsrs-lint` and `tsrs --lint`: oxlint runs `<binary> headless [flags]` with the
//! payload on stdin and reads protocol frames from stdout.

use std::io::{self, Read, Write};

use crate::provider::{NoExtraRules, RuleProvider};
use crate::{engine, payload, protocol};

/// Returns `true` when `args` asks only for the provider's rule list (`list-rules` or `headless --list-rules`).
pub fn is_list_rules_request(args: &[String]) -> bool {
    list_rules_extra_args(args).is_some()
}

fn list_rules_extra_args(args: &[String]) -> Option<&[String]> {
    match args.first().map(String::as_str) {
        Some("list-rules") => Some(&args[1..]),
        Some("headless" | "--headless")
            if matches!(args.get(1).map(String::as_str), Some("--list-rules" | "-list-rules")) =>
        {
            Some(&args[2..])
        }
        _ => None,
    }
}

/// Runs [`run`] on stdin and stdout on a thread with a large stack (checking recurses deeply), as both binaries do.
///
/// Enables the fast preset unless `TSRS_FAST=0`.
/// `args` excludes the program name (and `--lint`). Returns the exit status.
pub fn main(args: Vec<String>) -> i32 {
    main_with_provider(args, &NoExtraRules)
}

/// Like [`main`], with additional embedder-provided lint rules.
pub fn main_with_provider(args: Vec<String>, provider: &dyn RuleProvider) -> i32 {
    if let Some(extra) = list_rules_extra_args(&args) {
        return handle_list_rules(extra, provider, &mut io::stdout().lock());
    }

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
    std::thread::scope(|scope| {
        let result = std::thread::Builder::new()
            .name("tsrs-lint".into())
            .stack_size(512 * 1024 * 1024)
            .spawn_scoped(scope, move || {
                run_with_provider(
                    args,
                    &mut io::stdin().lock(),
                    &mut io::BufWriter::new(tsrs_core::stdout::StdoutWriter::new()),
                    provider,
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
    })
}

fn handle_list_rules(
    extra_args: &[String],
    provider: &dyn RuleProvider,
    output: &mut dyn Write,
) -> i32 {
    if let Some(extra) = extra_args.first() {
        if matches!(extra.as_str(), "--help" | "-h") {
            print_usage();
            return 0;
        }
        eprintln!("unknown option: {extra}");
        return 1;
    }
    let mut out = String::from(r#"{"version":1,"rules":["#);
    for (i, name) in provider.list_rules().iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        out.push_str(r#"{"name":"#);
        tsrs_core::json::write_compact_string(&mut out, name);
        out.push('}');
    }
    out.push_str("]}\n");
    if let Err(error) = output.write_all(out.as_bytes()).and_then(|()| output.flush()) {
        eprintln!("could not write rule list: {error}");
        return 1;
    }
    0
}

fn print_usage() {
    eprintln!(
        "Usage: tsrs-lint headless [--fix] [--fix-suggestions] [--runExternalCode] [--debug timings] [--list-rules] | list-rules"
    );
}

/// Parses `headless [--fix] [--fix-suggestions] [--runExternalCode] [--debug timings] [--list-rules]` or `list-rules`.
///
/// Reads the payload from `input`, lints it from the current directory and writes the frames to `output`. Returns
/// the exit status.
pub fn run(
    args: impl IntoIterator<Item = String>,
    input: &mut dyn Read,
    output: &mut dyn Write,
) -> i32 {
    run_with_provider(args, input, output, &NoExtraRules)
}

/// Like [`run`], with additional embedder-provided lint rules.
pub fn run_with_provider(
    args: impl IntoIterator<Item = String>,
    input: &mut dyn Read,
    output: &mut dyn Write,
    provider: &dyn RuleProvider,
) -> i32 {
    let args: Vec<String> = args.into_iter().collect();
    if let Some(extra) = list_rules_extra_args(&args) {
        return handle_list_rules(extra, provider, output);
    }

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
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "headless" | "--headless" => headless = true,
            "-fix" | "--fix" => options.fix = true,
            "-fix-suggestions" | "--fix-suggestions" => options.fix_suggestions = true,
            "-runExternalCode" | "--runExternalCode" => options.run_external_code = true,
            "-debug" | "--debug" => {
                if args.next().as_deref() == Some("timings") {
                    options.debug_timings = true;
                } else {
                    eprintln!("--debug requires timings");
                    return 1;
                }
            }
            "--help" | "-h" => {
                print_usage();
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
        let mut text = String::new();
        input.read_to_string(&mut text).map_err(|e| format!("error reading from stdin: {e}"))?;
        let payload = payload::deserialize_payload(&text)
            .map_err(|e| format!("error parsing config: {e}"))?;
        let cwd =
            std::env::current_dir().map_err(|e| format!("error getting current directory: {e}"))?;
        engine::run_with_provider(&payload, options, &cwd.to_string_lossy(), output, provider)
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
