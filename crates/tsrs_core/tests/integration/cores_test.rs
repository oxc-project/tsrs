use tsrs_core::cores::cores_within;

/// (cores in the CPU set, `cpu.max` of the process's cgroup and of those above it, cores)
const TABLE: &[(usize, &[&str], usize)] = &[
    (16, &["max 100000\n"], 16),
    (16, &["50000 100000\n"], 1),
    (16, &["100000 100000\n"], 1),
    (16, &["400000 100000\n"], 4),
    // A fraction of a core gets a checker.
    (16, &["150000 100000\n"], 2),
    (16, &["350000 100000\n"], 4),
    // Never more than the CPU set, also where it equals the rounded-down limit.
    (1, &["150000 100000\n"], 1),
    (2, &["250000 100000\n"], 2),
    (2, &["max 100000\n"], 2),
    // The tightest limit counts, wherever it is set.
    (16, &["max 100000\n", "150000 100000\n"], 2),
    (16, &["150000 100000\n", "100000 100000\n"], 1),
    (16, &["100000 100000\n", "150000 100000\n", "max 100000\n"], 1),
    // Not a limit.
    (16, &["", "150000\n", "150000 0\n"], 16),
];

#[test]
fn the_cpu_set_and_the_tightest_limit_rounded_up() {
    for &(cpu_set, cpu_max, cores) in TABLE {
        assert_eq!(cores_within(cpu_set, cpu_max), cores, "{cpu_set} cores, cpu.max {cpu_max:?}");
    }
}

/// Without a CPU limit, this is the standard library's count. With one it can only be a core more, for the fraction.
#[test]
fn the_machine_has_the_standard_librarys_cores() {
    let standard = std::thread::available_parallelism().unwrap().get();
    let cores = tsrs_core::cores::available();
    assert!(
        cores == standard || cores == standard + 1,
        "{cores} cores, the standard library: {standard}"
    );
}
