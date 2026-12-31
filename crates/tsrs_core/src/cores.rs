//! How many cores this process may use.
//!
//! What sizes itself by the machine asks here, so that all of it agrees: the parse threads, `--fast`'s checkers,
//! `-b --fast`'s builders and checker budget, and the linter's threads (`tools/lint/source.mjs` checks this).

/// The cores this process may use: its CPU set, or a container's CPU limit rounded up if that is lower.
///
/// `std::thread::available_parallelism` rounds the limit down, and a checker short of the limit leaves the rest of it
/// unused: with 1.5 CPUs, one checker would use only one of them (notes/perf-default-checkers-few-cores.md). The Go
/// runtime rounds up, too. Only cgroup v2 limits are read here; a cgroup v1 limit stays rounded down.
pub fn available() -> usize {
    #[cfg(target_os = "linux")]
    if let Some(cores) = under_cgroup_v2() {
        return cores;
    }
    // Go's checker count where the system cannot tell.
    std::thread::available_parallelism().map_or(4, std::num::NonZero::get)
}

// None without a `cpu.max` file: under cgroup v1, and in the root group of a machine.
#[cfg(target_os = "linux")]
fn under_cgroup_v2() -> Option<usize> {
    let groups = crate::utf8::read_to_string("/proc/self/cgroup").ok()?;
    let group = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
    let root = std::path::Path::new("/sys/fs/cgroup");
    // A limit holds for every group below it.
    let cpu_max: Vec<String> = root
        .join(group)
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .filter_map(|dir| crate::utf8::read_to_string(dir.join("cpu.max")).ok())
        .collect();
    if cpu_max.is_empty() {
        return None;
    }
    let cpu_set = rustix::thread::sched_getaffinity(None).ok()?.count() as usize;
    Some(cores_within(cpu_set, &cpu_max))
}

/// `cpu_set`, or fewer cores under the tightest of the limits.
///
/// A limit is the content of a cgroup's `cpu.max`: "<quota> <period>", or "max <period>" for none.
pub fn cores_within(cpu_set: usize, cpu_max: &[impl AsRef<str>]) -> usize {
    cpu_max
        .iter()
        .filter_map(|limit| {
            let (quota, period) = limit.as_ref().trim_end().split_once(' ')?;
            let period: std::num::NonZero<usize> = period.parse().ok()?;
            Some(quota.parse::<usize>().ok()?.div_ceil(period.get()).max(1))
        })
        .fold(cpu_set, usize::min)
}
