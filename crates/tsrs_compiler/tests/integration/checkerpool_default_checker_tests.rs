use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tsrs_compiler::checkerpool::{
    checker_count_upper_bound, default_checkers_for_parallelism, fast_build_builders,
    fast_build_checkers,
};
use tsrs_compiler::{Context, Program, ProgramOptions, new_compiler_host, new_program};
use tsrs_core::{CompilerOptions, P};
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, vfstest};

/// The default is every core up to 16, half the cores above that, never below Go's 4 or above 32: a 17-33 core
/// machine keeps 16 (half its cores rounds below the small-machine count), 34 cores get 17, 64 or more get 32.
#[test]
fn every_core_up_to_sixteen_then_half_the_cores() {
    let table = [
        (1, 4),
        (2, 4),
        (4, 4),
        (6, 6),
        (8, 8),
        (9, 9),
        (12, 12),
        (16, 16),
        (18, 16),
        (32, 16),
        (33, 16),
        (34, 17),
        (48, 24),
        (64, 32),
        (128, 32),
    ];
    for (cores, checkers) in table {
        assert_eq!(default_checkers_for_parallelism(cores), checkers, "{cores} cores");
    }
}

/// `-b --fast` builds a project per core up to 8, then a quarter of the cores, never fewer than Go's 4 or more
/// than 16.
#[test]
fn fast_build_runs_a_builder_per_core_up_to_eight_then_a_quarter_of_the_cores() {
    let table =
        [(1, 4), (2, 4), (4, 4), (6, 6), (8, 8), (16, 8), (32, 8), (48, 12), (64, 16), (128, 16)];
    for (cores, builders) in table {
        assert_eq!(fast_build_builders(cores), builders, "{cores} cores");
    }
}

/// A project of a `-b --fast` build gets a checker per 8 cores, from 1 to Go's 4, and one more per 32 checked files
/// up to what a program checked alone gets: small projects share the cores with the other builders, and a large one,
/// which the projects after it wait for, is not held to their count.
#[test]
fn fast_build_checkers_follow_the_cores_and_the_project_size() {
    // (cores, checked files, checkers)
    let table = [
        (4, 30, 1),
        (8, 30, 1),
        (16, 30, 2),
        (32, 30, 4),
        (64, 30, 4),
        (4, 250, 4),
        (8, 250, 7),
        (32, 250, 7),
        (8, 1500, 8),
        (16, 1500, 16),
        (32, 1500, 16),
        (64, 1500, 32),
    ];
    for (cores, files, checkers) in table {
        assert_eq!(fast_build_checkers(cores, files), checkers, "{cores} cores, {files} files");
    }
    // The default builders, each checking a small project, use every core.
    for cores in [8, 16, 24, 32, 48, 64] {
        assert_eq!(
            fast_build_builders(cores) * fast_build_checkers(cores, 1),
            cores,
            "{cores} cores"
        );
    }
}

struct ConfigHost(Arc<dyn FS>);

impl ParseConfigHost for ConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.0
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

fn program_with_files(count: usize) -> &'static Program {
    let mut files: Vec<(String, vfstest::MapFile)> = (0..count)
        .map(|i| (format!("/src/f{i}.ts"), format!("export const v{i} = {i};").into()))
        .collect();
    files.push(("/tsconfig.json".into(), r#"{"compilerOptions":{"noLib":true}}"#.into()));
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files, true));
    let host: &'static ConfigHost = Box::leak(Box::new(ConfigHost(Arc::clone(&fs))));
    let (config, diagnostics) =
        tsoptions::get_parsed_command_line_of_config_file("/tsconfig.json", None, None, host, None);
    assert_eq!(diagnostics, [] as [P<tsrs_ast::Diagnostic>; 0]);
    let host = new_compiler_host("/", fs, "", None, None, None);
    new_program(&Context::background(), ProgramOptions::new(P::new(config.unwrap()), host)).unwrap()
}

/// With `--fast`, `RAYON_NUM_THREADS` stands in for the core count and is the most checkers a program gets. Without
/// `--fast` the count stays Go's 4. Each case runs in a child process, because the variables apply to a whole process.
#[test]
fn rayon_num_threads_limits_the_checkers_of_fast_mode() {
    const CHILD: &str = "TSRS_RAYON_CHECKERS_CASE";
    // (TSRS_FAST, RAYON_NUM_THREADS, checkers before the program is known, checkers of a 200-file program)
    let table = [
        ("0", "2", 4, 4),
        ("1", "1", 1, 1),
        ("1", "2", 2, 2),
        ("1", "6", 6, 6),
        ("1", "16", 16, 6),
        ("1", "64", 32, 6),
    ];
    if let Ok(case) = std::env::var(CHILD) {
        let (_, threads, upper_bound, checkers) = table[case.parse::<usize>().unwrap()];
        let default = CompilerOptions::default();
        assert_eq!(checker_count_upper_bound(&default, false), upper_bound, "{threads} threads");
        let explicit = CompilerOptions { checkers: Some(5), ..Default::default() };
        assert_eq!(checker_count_upper_bound(&explicit, false), 5, "{threads} threads");
        let started = AtomicUsize::new(0);
        program_with_files(200).for_each_checker_parallel(|_, _| {
            started.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(started.into_inner(), checkers, "{threads} threads");
        return;
    }
    for (case, (fast, threads, ..)) in table.iter().enumerate() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["rayon_num_threads_limits_the_checkers_of_fast_mode", "--test-threads=1"])
            .env(CHILD, case.to_string())
            .env("TSRS_FAST", fast)
            .env("RAYON_NUM_THREADS", threads)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed;"), "the child ran no test:\n{stdout}");
    }
}
