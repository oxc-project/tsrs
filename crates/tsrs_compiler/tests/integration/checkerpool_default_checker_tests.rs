use tsrs_compiler::checkerpool::{
    default_checkers_for_parallelism, fast_build_builders, fast_build_checkers,
    fast_checkers_for_parallelism,
};

/// Every core up to 16, half the cores above that, never below Go's 4 or above 32: a 17-33 core machine keeps 16 (half
/// its cores rounds below the small-machine count), 34 cores get 17, 64 or more get 32. A one-shot `--fast` check
/// keeps this many checkers for good and adds the rest as helpers; it caps a `-b --fast` project's checkers.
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

/// A one-shot `--fast` check gets every core, never below Go's 4 or above 32. Above
/// `default_checkers_for_parallelism`'s count, the rest are helpers the memory budget may drop.
#[test]
fn fast_checks_every_core_up_to_thirty_two() {
    let table = [
        (1, 4),
        (2, 4),
        (4, 4),
        (6, 6),
        (8, 8),
        (16, 16),
        (18, 18),
        (32, 32),
        (33, 32),
        (48, 32),
        (64, 32),
        (128, 32),
    ];
    for (cores, checkers) in table {
        assert_eq!(fast_checkers_for_parallelism(cores), checkers, "{cores} cores");
        assert!(checkers >= default_checkers_for_parallelism(cores), "{cores} cores");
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
