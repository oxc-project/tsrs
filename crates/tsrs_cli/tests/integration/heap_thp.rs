//! Linux mimalloc heap transparent-huge-page policy integration tests.

#[cfg(all(target_os = "linux", not(feature = "system-alloc")))]
mod linux {
    use std::fmt::Write as _;
    use std::path::Path;
    use std::process::Command;

    /// `mi_process_init()` runs before `allow_thp` is set to 0 (so that mimalloc does not call `PR_SET_THP_DISABLE`), and
    /// its 4.25 MiB startup page map can get a 2 MiB huge page: about 1 reading in 20. The same small project with
    /// `TSRS_HUGE_HEAP_PAGES=1` reads 54 MiB or more.
    const STARTUP_HUGE_MIB: f64 = 4.0;

    fn kernel_thp_mode() -> String {
        std::fs::read_to_string("/sys/kernel/mm/transparent_hugepage/enabled").unwrap_or_default()
    }

    fn parse_smaps_huge_mib(stderr: &str, prefix: &str) -> Option<f64> {
        let mut last = None;
        for line in stderr.lines() {
            if let Some(rest) = line.trim().strip_prefix(prefix)
                && let Some(val) = rest.split(',').nth(2).and_then(|s| s.trim().parse::<f64>().ok())
            {
                last = Some(val);
            }
        }
        last
    }

    fn write_small_project(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("tsconfig.json"),
            r#"{"compilerOptions":{"strict":true,"target":"esnext","noEmit":true,"types":[]},"include":["src"]}"#,
        )
        .unwrap();
        for i in 0..30 {
            let mut body = String::new();
            for j in 0..4 {
                let _ = write!(
                    body,
                    "export interface I{i}_{j} {{ a: number; b: string; }}\nexport function f{i}_{j}(x: I{i}_{j}): number {{ return x.a + {j}; }}\n"
                );
            }
            std::fs::write(dir.join(format!("src/f{i}.ts")), body).unwrap();
        }
    }

    #[test]
    fn version_keeps_4k_starter_arena() {
        let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .arg("--version")
            .env_remove("MIMALLOC_ALLOW_THP")
            .env_remove("MIMALLOC_ARENA_RESERVE")
            .env_remove("TSRS_HUGE_HEAP_PAGES")
            .env("MIMALLOC_VERBOSE", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        let expected_kib = tsrs_core::allocator::STARTER_ARENA_MIB * 1024;
        assert!(
            stderr.contains(&format!("reserved {expected_kib} KiB")),
            "expected {} MiB starter arena:\n{stderr}",
            tsrs_core::allocator::STARTER_ARENA_MIB
        );
        assert!(
            !stderr.contains("reserved 1048576 KiB"),
            "--version should not reserve a 1 GiB arena:\n{stderr}"
        );
    }

    #[test]
    fn small_run_and_off_switch_preserve_4k_heap_and_huge_arena() {
        let dir = std::env::temp_dir().join(format!("tsrs-heap-thp-small-{}", std::process::id()));
        write_small_project(&dir);
        let thp = kernel_thp_mode();

        // Default small run fits inside the 4 KiB starter arena.
        let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--fast", "--noEmit", "-p"])
            .arg(&dir)
            .env_remove("MIMALLOC_ALLOW_THP")
            .env_remove("MIMALLOC_ARENA_RESERVE")
            .env_remove("TSRS_HUGE_HEAP_PAGES")
            .env("MIMALLOC_VERBOSE", "1")
            .env("TSRS_MEM_SPLIT", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        let expected_kib = tsrs_core::allocator::STARTER_ARENA_MIB * 1024;
        assert!(
            stderr.contains(&format!("reserved {expected_kib} KiB")),
            "expected {} MiB starter arena:\n{stderr}",
            tsrs_core::allocator::STARTER_ARENA_MIB
        );
        if !thp.contains("[always]") {
            let huge = parse_smaps_huge_mib(&stderr, "heap and other anonymous:")
                .expect("TSRS_MEM_SPLIT heap line");
            assert!(
                huge <= STARTUP_HUGE_MIB,
                "small run should keep its heap on 4 KiB pages (got {huge} MiB, thp={thp}):\n{stderr}"
            );
        }

        // `TSRS_HUGE_HEAP_PAGES=0` restores the 1 GiB 4 KiB heap without calling `PR_SET_THP_DISABLE`,
        // so the compiler's own arena keeps THP while the heap stays at 0 MiB THP.
        let off = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--fast", "--noEmit", "-p"])
            .arg(&dir)
            .env_remove("MIMALLOC_ALLOW_THP")
            .env_remove("MIMALLOC_ARENA_RESERVE")
            .env("TSRS_HUGE_HEAP_PAGES", "0")
            .env("MIMALLOC_VERBOSE", "1")
            .env("TSRS_MEM_SPLIT", "1")
            .output()
            .unwrap();
        let off_stderr = String::from_utf8_lossy(&off.stderr);
        assert!(off.status.success(), "{off_stderr}");
        assert!(
            off_stderr.contains("reserved 1048576 KiB"),
            "TSRS_HUGE_HEAP_PAGES=0 should keep mimalloc's default 1 GiB 4 KiB arena:\n{off_stderr}"
        );
        if !thp.contains("[always]") {
            let off_huge = parse_smaps_huge_mib(&off_stderr, "heap and other anonymous:")
                .expect("TSRS_MEM_SPLIT heap line");
            assert!(
                off_huge <= STARTUP_HUGE_MIB,
                "TSRS_HUGE_HEAP_PAGES=0 must keep the heap on 4 KiB pages (got {off_huge} MiB, thp={thp}):\n{off_stderr}"
            );
        }
        if thp.contains("[madvise]") || thp.contains("[always]") {
            let arena_huge = parse_smaps_huge_mib(&off_stderr, "arena reservation:")
                .expect("TSRS_MEM_SPLIT arena line");
            assert!(
                arena_huge > 0.0,
                "TSRS_HUGE_HEAP_PAGES=0 must keep arena THP enabled (thp={thp}):\n{off_stderr}"
            );
        }

        // `TSRS_HUGE_HEAP_PAGES=1` opts directly into huge heap pages on Arena 0.
        let on = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--fast", "--noEmit", "-p"])
            .arg(&dir)
            .env_remove("MIMALLOC_ALLOW_THP")
            .env_remove("MIMALLOC_ARENA_RESERVE")
            .env("TSRS_HUGE_HEAP_PAGES", "1")
            .env("TSRS_MEM_SPLIT", "1")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let on_stderr = String::from_utf8_lossy(&on.stderr);
        assert!(on.status.success(), "{on_stderr}");
        if thp.contains("[madvise]") || thp.contains("[always]") {
            let on_huge = parse_smaps_huge_mib(&on_stderr, "heap and other anonymous:")
                .expect("TSRS_MEM_SPLIT heap line");
            assert!(
                on_huge > 0.0,
                "TSRS_HUGE_HEAP_PAGES=1 should back heap allocations with THP (thp={thp}):\n{on_stderr}"
            );
        }
    }

    fn write_large_project(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("tsconfig.json"),
            r#"{"compilerOptions":{"strict":true,"target":"esnext","noEmit":true,"types":[]},"include":["src"]}"#,
        )
        .unwrap();
        let mut base = String::from("export type K = ");
        for i in 0..500 {
            if i > 0 {
                base.push_str(" | ");
            }
            let _ = write!(base, "\"k{i}\"");
        }
        base.push_str(
            ";\nexport type Big<T> = { [P in K]: T };\nexport type Big2<T> = { [P in K]: T };\n",
        );
        std::fs::write(dir.join("src/base.ts"), base).unwrap();
        for f in 0..24 {
            let mut body = String::from("import type { Big, Big2 } from \"./base\";\n");
            for j in 0..450 {
                let _ = writeln!(
                    body,
                    "export const a{j}: Big<{{ k: {j} }}> = {{}} as Big2<{{ k: {j} }}>;"
                );
            }
            std::fs::write(dir.join(format!("src/f{f}.ts")), body).unwrap();
        }
    }

    #[test]
    fn large_run_switches_to_huge_pages_past_starter_arena() {
        let dir = std::env::temp_dir().join(format!("tsrs-heap-thp-large-{}", std::process::id()));
        write_large_project(&dir);
        let thp = kernel_thp_mode();

        let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--fast", "--noEmit", "--checkers", "16", "-p"])
            .arg(&dir)
            .env_remove("MIMALLOC_ALLOW_THP")
            .env_remove("MIMALLOC_ARENA_RESERVE")
            .env_remove("TSRS_HUGE_HEAP_PAGES")
            .env("MIMALLOC_VERBOSE", "1")
            .env("TSRS_MEM_SPLIT", "1")
            .output()
            .unwrap();
        let off = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--fast", "--noEmit", "--checkers", "16", "-p"])
            .arg(&dir)
            .env_remove("MIMALLOC_ALLOW_THP")
            .env_remove("MIMALLOC_ARENA_RESERVE")
            .env("TSRS_HUGE_HEAP_PAGES", "0")
            .env("MIMALLOC_VERBOSE", "1")
            .env("TSRS_MEM_SPLIT", "1")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        let expected_kib = tsrs_core::allocator::STARTER_ARENA_MIB * 1024;
        assert!(
            stderr.contains(&format!("reserved {expected_kib} KiB")),
            "expected {} MiB starter arena:\n{stderr}",
            tsrs_core::allocator::STARTER_ARENA_MIB
        );
        assert!(
            stderr.contains("reserved 1048576 KiB"),
            "large run should spill past the starter arena into a 1 GiB arena:\n{stderr}"
        );
        if thp.contains("[madvise]") || thp.contains("[always]") {
            let huge = parse_smaps_huge_mib(&stderr, "heap and other anonymous:")
                .expect("TSRS_MEM_SPLIT heap line");
            assert!(
                huge >= 32.0,
                "large run past the starter arena should use huge heap pages (got {huge} MiB, thp={thp}):\n{stderr}"
            );
        }

        let off_stderr = String::from_utf8_lossy(&off.stderr);
        assert!(off.status.success(), "{off_stderr}");
        if !thp.contains("[always]") {
            let off_huge = parse_smaps_huge_mib(&off_stderr, "heap and other anonymous:")
                .expect("TSRS_MEM_SPLIT heap line");
            assert!(
                off_huge <= STARTUP_HUGE_MIB,
                "TSRS_HUGE_HEAP_PAGES=0 must keep the >256 MiB heap off huge pages (got {off_huge} MiB, thp={thp}):\n{off_stderr}"
            );
        }
        if thp.contains("[madvise]") || thp.contains("[always]") {
            let arena_huge = parse_smaps_huge_mib(&off_stderr, "arena reservation:")
                .expect("TSRS_MEM_SPLIT arena line");
            assert!(
                arena_huge > 0.0,
                "TSRS_HUGE_HEAP_PAGES=0 must keep arena THP enabled on a large run (thp={thp}):\n{off_stderr}"
            );
        }
    }
}
