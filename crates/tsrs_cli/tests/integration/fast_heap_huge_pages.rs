// `--fast` on Linux glibc sets mimalloc's `allow_thp` and `arena_reserve` before mimalloc starts (src/main.rs
// `fast_heap_huge_pages`), routes `>= 4 KiB` allocations through the shared packed huge-page pool (`src/thp_pool.rs`),
// and, once the pool holds 4 MiB per checker, enables mimalloc THP for arenas beyond the initial 64 MiB 4 KiB-page
// arena (armed at parse end).

use std::process::Command;

fn option(name: &str, args: &[&str], env: &[(&str, &str)]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(args)
        .env_remove("TSRS_FAST")
        .env_remove("TSRS_FAST_HEAP_HUGE_PAGES")
        .env_remove("MIMALLOC_ALLOW_THP")
        .env_remove("MIMALLOC_ARENA_RESERVE")
        .envs(env.iter().copied())
        .env("MIMALLOC_VERBOSE", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stderr.lines().find(|l| l.contains(&format!("option '{name}'")));
    line.unwrap_or_else(|| panic!("{args:?}: no {name} line in\n{stderr}"))
        .rsplit(':')
        .next()
        .unwrap()
        .trim()
        .to_string()
}

#[test]
fn fast_gives_the_heap_huge_pages() {
    let allow_thp = |args: &[&str], env: &[(&str, &str)]| option("allow_thp", args, env);
    assert_eq!(allow_thp(&["--version"], &[]), "0");
    assert_eq!(allow_thp(&["--version", "--fast"], &[]), "1");
    assert_eq!(allow_thp(&["--version", "-Fast"], &[]), "1");
    assert_eq!(allow_thp(&["--fast", "--version", "--fast", "false"], &[]), "0");
    assert_eq!(allow_thp(&["--version"], &[("TSRS_FAST", "1")]), "1");
    assert_eq!(allow_thp(&["--version", "--fast", "false"], &[("TSRS_FAST", "1")]), "0");
    assert_eq!(allow_thp(&["--version", "--fast"], &[("MIMALLOC_ALLOW_THP", "0")]), "0");
    assert_eq!(allow_thp(&["--version", "--fast"], &[("TSRS_FAST_HEAP_HUGE_PAGES", "0")]), "0");
    assert_eq!(allow_thp(&["--version", "--fast", "--watch"], &[]), "0");
    assert_eq!(allow_thp(&["--version", "--fast", "-w"], &[]), "0");
    assert_eq!(allow_thp(&["--version", "--fast", "--maxMemory", "4G"], &[]), "0");
}

#[test]
fn fast_reserves_the_heap_in_small_arenas() {
    let reserve = |args: &[&str], env: &[(&str, &str)]| option("arena_reserve", args, env);
    assert_eq!(reserve(&["--version"], &[]), "1048576 KiB");
    assert_eq!(reserve(&["--version", "--fast"], &[]), "65536 KiB");
    assert_eq!(
        reserve(&["--version", "--fast"], &[("MIMALLOC_ARENA_RESERVE", "256MiB")]),
        "262144 KiB"
    );
}

fn parse_end_report(args: &[&str], env: &[(&str, &str)]) -> Option<String> {
    let case = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/leaf-alternative-containers");
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(case)
        .args(["-p", ".", "--noEmit", "--pretty", "false", "--checkers", "2"])
        .args(args)
        .env_remove("TSRS_FAST")
        .env_remove("TSRS_FAST_HEAP_HUGE_PAGES")
        .env_remove("MIMALLOC_ALLOW_THP")
        .envs(env.iter().copied())
        .env("TSRS_MEM_SPLIT", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stderr.lines().find_map(|l| l.strip_prefix("tsrs mem split: heap huge pages "))?;
    Some(line.split(" (").next().unwrap().to_string())
}

#[test]
fn fast_enables_heap_huge_pages_at_parse_end() {
    // `--checkers 2`: on from 8 MiB of pool.
    assert_eq!(parse_end_report(&["--fast"], &[]).as_deref(), Some("on at 8 MiB of pool"));
    assert_eq!(parse_end_report(&["--fast"], &[("TSRS_FAST_HEAP_HUGE_PAGES", "0")]), None);
    assert_eq!(parse_end_report(&[], &[]), None);
    assert_eq!(parse_end_report(&["--fast"], &[("MIMALLOC_ALLOW_THP", "1")]), None);
}

#[test]
fn fast_does_not_enable_for_server_or_lint_modes() {
    let allow_thp = |args: &[&str], env: &[(&str, &str)]| option("allow_thp", args, env);
    assert_eq!(allow_thp(&["--lsp", "--version", "--fast"], &[]), "0");
    assert_eq!(allow_thp(&["--api", "--version", "--fast"], &[]), "0");
    assert_eq!(allow_thp(&["--lint", "--version", "--fast"], &[]), "0");
}

#[test]
fn fast_matches_default_output() {
    let case = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/leaf-alternative-containers");
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .current_dir(&case)
            .args(["-p", ".", "--noEmit", "--pretty", "false", "--checkers", "2"])
            .args(extra)
            .env_remove("TSRS_FAST")
            .env_remove("TSRS_FAST_HEAP_HUGE_PAGES")
            .env_remove("MIMALLOC_ALLOW_THP")
            .env_remove("MIMALLOC_ARENA_RESERVE")
            .output()
            .unwrap()
    };
    let default_out = run(&[]);
    let fast_out = run(&["--fast"]);
    assert_eq!(fast_out.status.code(), default_out.status.code());
    assert_eq!(fast_out.stdout, default_out.stdout);
}
