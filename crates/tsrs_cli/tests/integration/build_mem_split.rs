// Concurrent programs have different phase boundaries. Their only common
// measurement point is process exit.
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn mem_split_reports_at_exit_with_concurrent_builders() {
    let dir = std::env::temp_dir().join(format!("tsrs-build-mem-split-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // Independent projects, so that both builders build at once.
    let mut references = Vec::new();
    for p in 0..24 {
        let project = dir.join(format!("p{p}"));
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("tsconfig.json"),
            r#"{ "compilerOptions": { "composite": true, "rootDir": "src", "outDir": "out", "strict": true }, "include": ["src"] }"#,
        )
        .unwrap();
        std::fs::write(
            project.join("src/index.ts"),
            format!("export const value{p}: number = {p};\n"),
        )
        .unwrap();
        references.push(format!(r#"{{ "path": "p{p}" }}"#));
    }
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(r#"{{ "files": [], "references": [{}] }}"#, references.join(", ")),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["-b", "--builders", "4"])
        .current_dir(&dir)
        .env("TSRS_MEM_SPLIT", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run tsrs");
    // The walk could also spin forever: fail instead of hanging the test run.
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(120) {
            child.kill().unwrap();
            panic!("tsrs -b with TSRS_MEM_SPLIT=1 did not finish in 120 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "{:?}\n{}{stderr}",
        out.status,
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(stderr.contains("tsrs mem split: exit"), "{stderr}");
    assert!(stderr.contains("allocator counters): skipped"), "{stderr}");
    assert!(!stderr.contains("tsrs mem split: parse end"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(any(feature = "system-alloc", miri)))]
#[test]
fn purge_reports_the_allocator_counters_before_and_after_collection() {
    let dir = std::env::temp_dir().join(format!("tsrs-heap-counters-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("input.ts"), "const id = (n: number) => n;").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["--noEmit", "--pretty", "false", "input.ts"])
        .current_dir(&dir)
        .env("TSRS_MEM_SPLIT", "purge")
        .output()
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let report = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{report}");
    let mut snapshots = report.split("tsrs mem split: ").skip(1);
    for phase in ["parse end", "check end", "check end, after mi_collect(true)", "exit"] {
        let snapshot = snapshots.next().unwrap_or_else(|| panic!("missing {phase} in {report}"));
        assert_eq!(snapshot.lines().next(), Some(phase), "{report}");
        let counters = snapshot
            .lines()
            .find_map(|line| line.strip_prefix("  heap (allocator counters): "))
            .unwrap_or_else(|| panic!("missing allocator counters in {snapshot}"));
        let (pages, rest) = counters.split_once(" pages, ").unwrap();
        assert!(pages.parse::<usize>().unwrap() > 0, "{snapshot}");
        assert!(
            rest.contains("MiB committed in pages")
                && rest.contains("MiB allocated")
                && rest.ends_with("MiB committed total"),
            "{snapshot}"
        );
    }
}
