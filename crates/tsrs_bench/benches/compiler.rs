use std::sync::OnceLock;

use criterion::Criterion;
use tsrs_bench::PreparedProject;

// `system-alloc` builds keep the system allocator, whose blocks Seabed's memory tool (Valgrind DHAT) sees.
#[cfg(not(feature = "system-alloc"))]
#[global_allocator]
static ALLOCATOR: mimalloc_safe::MiMalloc = mimalloc_safe::MiMalloc;

fn compiler(criterion: &mut Criterion) {
    // Register just the requested project, so one process never captures and retains all four programs.
    let name = std::env::var("TSRS_BENCH_PROJECT")
        .expect("set TSRS_BENCH_PROJECT to the project to benchmark");
    // Captured on first use, so `--list` doesn't compile the project.
    let project = OnceLock::new();
    criterion.benchmark_group("compiler").bench_function(&name, |b| {
        let project = project.get_or_init(|| PreparedProject::load(&name));
        b.iter_with_setup_wrapper(|runner| {
            let (sys, args) = project.invocation();
            let result = runner.run(|| sys.compile(args));
            project.verify(&result);
        });
    });
}

fn main() {
    // A compilation keeps its arenas until exit, so Criterion's calibration would keep allocating programs until
    // the process ran out of memory. Test mode runs the routine twice: once unmarked, then once marked for Seabed.
    assert!(
        std::env::args().any(|arg| arg == "--test" || arg == "--list"),
        "run with --test (as Seabed does) or --list"
    );
    #[cfg(all(target_os = "linux", not(any(feature = "system-alloc", miri))))]
    tsrs_core::allocator::init_mimalloc();
    // Compiler profiling switches can write files directly, bypassing the FS interface.
    for (name, _) in std::env::vars_os() {
        assert!(
            !name.as_encoded_bytes().starts_with(b"TSRS_") || name == "TSRS_BENCH_PROJECT",
            "unset compiler environment override {} before benchmarking",
            name.display()
        );
    }
    assert_eq!(
        std::env::var("RAYON_NUM_THREADS").as_deref(),
        Ok("1"),
        "run with RAYON_NUM_THREADS=1"
    );
    // Match the CLI's stack. Seabed's inscount counts the thread that runs the routine, which is this one.
    std::thread::Builder::new()
        .name("tsrs-bench".to_string())
        .stack_size(512 << 20)
        .spawn(|| {
            let mut criterion = Criterion::default().configure_from_args();
            compiler(&mut criterion);
            criterion.final_summary();
        })
        .unwrap()
        .join()
        .unwrap();
}
