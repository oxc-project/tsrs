// End-to-end soundness tests for stat-first Case-0 skipping in `tsrs --noEmit --incremental`.
// Compares incremental runs byte-for-byte (stdout + exit code) against uncached `tsrs --noEmit`.

use std::fs::{self, File, FileTimes};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn wait_past_racy_window() {
    std::thread::sleep(Duration::from_millis(2200));
}

fn scratch(name: &str) -> (PathBuf, PathBuf) {
    let base = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("tsrs-cli-stat-skip-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let proj = base.join("proj");
    let cache_dir = base.join("statcache-home");
    fs::create_dir_all(&proj).unwrap();
    fs::create_dir_all(&cache_dir).unwrap();
    (proj, cache_dir)
}

fn write_file(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn run_tsrs(dir: &Path, cache_dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(args)
        .args(["--pretty", "false"])
        .env("TSRS_STAT_CACHE_DIR", cache_dir)
        .current_dir(dir)
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
}

fn assert_matches_uncached(dir: &Path, cache_dir: &Path) -> (Option<i32>, String) {
    let inc = run_tsrs(dir, cache_dir, &["--noEmit", "--incremental"]);
    let fresh = run_tsrs(dir, cache_dir, &["--noEmit", "--incremental", "false"]);
    assert_eq!(inc, fresh, "incremental output differed from uncached run");
    inc
}

#[test]
fn cli_stat_skip_root_layout_case0_external_sidecar_and_mutations() {
    let (dir, cache_dir) = scratch("e2e");
    // Common root layout (`package.json`, `tsconfig.json`, `include: ["src"]`) where
    // `tsconfig.tsbuildinfo` is written into the project root itself.
    write_file(&dir, "package.json", r#"{"name":"app","version":"1.0.0"}"#);
    write_file(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    write_file(&dir, "node_modules/libx/package.json", r#"{"name":"libx","types":"./index.d.ts"}"#);
    write_file(&dir, "node_modules/libx/index.d.ts", "export declare const factor: number;\n");
    write_file(&dir, "src/helper.ts", "export const base: number = 10;\n");
    write_file(
        &dir,
        "src/consumer.ts",
        "import { base } from './helper';\nimport { factor } from 'libx';\nexport const total: number = base * factor;\n",
    );
    write_file(&dir, "src/other.ts", "export const other: number = 1;\n");

    wait_past_racy_window();
    // 1. Cold incremental creates `.tsbuildinfo` in project root and ZERO sidecar files in project!
    let (code, out) = assert_matches_uncached(&dir, &cache_dir);
    assert_eq!(code, Some(0));
    assert_eq!(out, "");
    assert!(dir.join("tsconfig.tsbuildinfo").exists());
    assert!(
        !dir.join("tsconfig.tsbuildinfo.statcache").exists(),
        "must not write .statcache inside project directory"
    );

    // 2. Warm unchanged on root layout MUST hit Case-0 fast path on Run 2 (even though Run 1
    //    wrote `tsconfig.tsbuildinfo` into project root!).
    let (diag_code, diag_out) =
        run_tsrs(&dir, &cache_dir, &["--noEmit", "--incremental", "--extendedDiagnostics"]);
    assert_eq!(diag_code, Some(0));
    assert!(
        diag_out.contains("Parse time:") && diag_out.contains("0.000s"),
        "expected Case 0 zero-open fast path on root layout (Parse time 0.000s), got:\n{diag_out}"
    );

    // 3. Body edit introducing an error in `consumer.ts`.
    write_file(
        &dir,
        "src/consumer.ts",
        "import { base } from './helper';\nimport { factor } from 'libx';\nexport const total: string = base * factor;\n",
    );
    let (code, out) = assert_matches_uncached(&dir, &cache_dir);
    assert_ne!(code, Some(0));
    assert!(out.contains("TS2322"), "{out}");

    // 4. Warm unchanged WITH standing error hits Case 0 and replays identical output + exit code!
    wait_past_racy_window();
    let _ = assert_matches_uncached(&dir, &cache_dir);
    let (code_cached_err, out_cached_err) =
        run_tsrs(&dir, &cache_dir, &["--noEmit", "--incremental", "--extendedDiagnostics"]);
    assert_ne!(code_cached_err, Some(0));
    assert!(out_cached_err.contains("TS2322"), "{out_cached_err}");
    assert!(
        out_cached_err.contains("Parse time:") && out_cached_err.contains("0.000s"),
        "standing error unchanged run must hit Case 0, got:\n{out_cached_err}"
    );

    // 5. Fix `consumer.ts`, edit `helper.ts` export, then edit `node_modules/libx/index.d.ts`.
    write_file(
        &dir,
        "src/consumer.ts",
        "import { base } from './helper';\nimport { factor } from 'libx';\nexport const total: number = base * factor;\n",
    );
    wait_past_racy_window();
    assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

    write_file(&dir, "src/helper.ts", "export const base: string = \"10\";\n");
    let (code, out) = assert_matches_uncached(&dir, &cache_dir);
    assert_ne!(code, Some(0));
    assert!(out.contains("src/consumer.ts"), "{out}");

    write_file(&dir, "src/helper.ts", "export const base: number = 10;\n");
    wait_past_racy_window();
    assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

    write_file(&dir, "node_modules/libx/index.d.ts", "export declare const factor: string;\n");
    let (code, out) = assert_matches_uncached(&dir, &cache_dir);
    assert_ne!(code, Some(0));
    assert!(out.contains("src/consumer.ts"), "{out}");

    // 6. Racy same-second same-size edit with preserved mtime + delete/recreate + tsconfig edit.
    write_file(&dir, "node_modules/libx/index.d.ts", "export declare const factor: number;\n");
    wait_past_racy_window();
    let _ = assert_matches_uncached(&dir, &cache_dir);

    let other_path = dir.join("src/other.ts");
    let err_same = "export const other: number = \"\";\n";
    let ok_same = "export const other: number = 99;\n";
    assert_eq!(err_same.len(), ok_same.len());
    write_file(&dir, "src/other.ts", err_same);
    let mtime = fs::metadata(&other_path).unwrap().modified().unwrap();
    assert_ne!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

    write_file(&dir, "src/other.ts", ok_same);
    File::options()
        .write(true)
        .open(&other_path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(mtime))
        .unwrap();
    assert_eq!(assert_matches_uncached(&dir, &cache_dir), (Some(0), String::new()));

    wait_past_racy_window();
    let _ = assert_matches_uncached(&dir, &cache_dir);
    let old_mtime = fs::metadata(&other_path).unwrap().modified().unwrap();
    fs::remove_file(&other_path).unwrap();
    write_file(&dir, "src/other.ts", err_same);
    File::options()
        .write(true)
        .open(&other_path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(old_mtime))
        .unwrap();
    assert_ne!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

    write_file(&dir, "src/other.ts", "export const other: string = null;\n");
    wait_past_racy_window();
    assert_ne!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));
    write_file(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":false,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    assert_eq!(assert_matches_uncached(&dir, &cache_dir), (Some(0), String::new()));

    let _ = fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn cli_stat_skip_declaration_emit_diagnostics_replayed_on_case0() {
    let (dir, cache_dir) = scratch("decl-diags");
    write_file(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"declaration":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    write_file(&dir, "src/expr.ts", "export const C = class { private p = 1 };\n");
    write_file(&dir, "src/main.ts", "export const ok = 1;\n");

    wait_past_racy_window();
    let (c1, o1) = assert_matches_uncached(&dir, &cache_dir);
    assert_ne!(c1, Some(0));
    assert!(o1.contains("TS4094"), "expected TS4094 declaration error, got:\n{o1}");

    // Unchanged Run 2 must still report TS4094 identically (via Case 0!).
    let (c2, o2) = assert_matches_uncached(&dir, &cache_dir);
    assert_eq!((c2, o2.as_str()), (c1, o1.as_str()));

    // Unrelated edit must still report TS4094 identically.
    write_file(&dir, "src/main.ts", "export const ok = 2;\n");
    let (c3, o3) = assert_matches_uncached(&dir, &cache_dir);
    assert_eq!((c3, o3.as_str()), (c1, o1.as_str()));

    let _ = fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn cli_stat_skip_detects_all_unwatched_lookup_additions() {
    // 1. `paths` first fallback dir missing -> appears (`gen/dep.ts`).
    {
        let (dir, cache_dir) = scratch("lookup-paths");
        write_file(
            &dir,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[],"paths":{"@/*":["./gen/*","./src/*"]}},"include":["src"]}"#,
        );
        write_file(&dir, "src/dep.ts", "export const v: number = 1;\n");
        write_file(
            &dir,
            "src/main.ts",
            "import { v } from '@/dep';\nexport const n: number = v;\n",
        );
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));
        write_file(&dir, "gen/dep.ts", "export const v: string = 's';\n");
        let (code, out) = assert_matches_uncached(&dir, &cache_dir);
        assert_ne!(code, Some(0));
        assert!(out.contains("TS2322"), "{out}");
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    // 2. `dep.ts` shadows `dep.d.ts` under `files` list + `moduleSuffixes` (`dep.ios.ts`).
    {
        let (dir, cache_dir) = scratch("lookup-shadow-suffix");
        write_file(
            &dir,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[],"moduleSuffixes":[".ios",""]},"files":["src/main.ts"]}"#,
        );
        write_file(&dir, "src/dep.d.ts", "export declare const v: number;\n");
        write_file(
            &dir,
            "src/main.ts",
            "import { v } from './dep';\nexport const n: number = v;\n",
        );
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));
        write_file(&dir, "src/dep.ts", "export const v: string = 's';\n");
        assert_ne!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));
        wait_past_racy_window();
        write_file(&dir, "src/dep.ios.ts", "export const v: number = 1;\n");
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    // 3. Generated code behind `// @ts-ignore` + custom `typeRoots` + monorepo parent `@types`.
    {
        let (dir, cache_dir) = scratch("lookup-tsignore-typeroots");
        let app = dir.join("packages/app");
        write_file(&app, "package.json", r#"{"name":"app"}"#);
        write_file(
            &app,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"skipLibCheck":false,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":["*"],"paths":{"@gen/*":["./generated/*"]}},"include":["src"]}"#,
        );
        write_file(
            &app,
            "src/main.ts",
            "// @ts-ignore\nimport { v } from '@gen/dep';\nexport const n: number = v;\n",
        );
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&app, &cache_dir).0, Some(0));

        // Codegen appears behind `// @ts-ignore`.
        write_file(&app, "generated/dep.ts", "export const v: string = 's';\n");
        let (code, out) = assert_matches_uncached(&app, &cache_dir);
        assert_ne!(code, Some(0));
        assert!(out.contains("TS2322"), "{out}");

        // Restore clean, then add monorepo parent `node_modules/@types/g`.
        write_file(&app, "generated/dep.ts", "export const v: number = 1;\n");
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&app, &cache_dir).0, Some(0));
        write_file(&dir, "node_modules/@types/g/index.d.ts", "declare const bad: Missing;\n");
        let (code, out) = assert_matches_uncached(&app, &cache_dir);
        assert_ne!(code, Some(0));
        assert!(out.contains("TS2304"), "{out}");

        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }
}

#[cfg(unix)]
#[test]
fn cli_stat_skip_unwritable_buildinfo_and_symlink_retarget() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::SystemTime;

    // 1. Read-only `.tsbuildinfo` after edit must NEVER re-read stale buildinfo or hide TS5033.
    {
        let (dir, cache_dir) = scratch("ro-buildinfo");
        write_file(
            &dir,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
        );
        write_file(&dir, "src/main.ts", "export const n: number = 1;\n");
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

        let bi = dir.join("tsconfig.tsbuildinfo");
        fs::set_permissions(&bi, fs::Permissions::from_mode(0o444)).unwrap();
        write_file(&dir, "src/main.ts", "export const n: string = 1;\n");
        // Run 2 and Run 3 must both report TS2322 AND TS5033 (cannot write buildinfo).
        for _ in 0..2 {
            let (code, out) = run_tsrs(&dir, &cache_dir, &["--noEmit", "--incremental"]);
            assert_ne!(code, Some(0));
            assert!(out.contains("TS2322"), "missing TS2322:\n{out}");
            assert!(out.contains("TS5033"), "missing TS5033:\n{out}");
        }
        fs::set_permissions(&bi, fs::Permissions::from_mode(0o644)).unwrap();
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    // 2. Symlink retarget (same size & mtime) and cold non-incremental zero sidecar check.
    {
        let (dir, cache_dir) = scratch("symlink");
        write_file(
            &dir,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
        );
        let targets = dir.join("targets");
        fs::create_dir_all(&targets).unwrap();
        let fixed_mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let v1 = targets.join("v1.ts");
        let v2 = targets.join("v2.ts");
        let t1 = "export const val: number = 11;\n";
        let t2 = "export const val: string = \"\";\n";
        assert_eq!(t1.len(), t2.len());
        for (p, text) in [(&v1, t1), (&v2, t2)] {
            fs::write(p, text).unwrap();
            File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_times(FileTimes::new().set_modified(fixed_mtime))
                .unwrap();
        }
        fs::create_dir_all(dir.join("src")).unwrap();
        symlink(&v1, dir.join("src/link.ts")).unwrap();
        write_file(
            &dir,
            "src/main.ts",
            "import { val } from './link';\nexport const n: number = val;\n",
        );

        // Cold non-incremental run creates no buildinfo and no statcache.
        let (code, out) = run_tsrs(&dir, &cache_dir, &["--noEmit"]);
        assert_eq!(code, Some(0));
        assert_eq!(out, "");
        assert!(!dir.join("tsconfig.tsbuildinfo").exists());
        assert_eq!(fs::read_dir(&cache_dir).unwrap().count(), 0);

        // Incremental run creates cache, then retargeting symlink to same-size/same-mtime v2 is caught.
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

        fs::remove_file(dir.join("src/link.ts")).unwrap();
        symlink(&v2, dir.join("src/link.ts")).unwrap();
        let (code, out) = assert_matches_uncached(&dir, &cache_dir);
        assert_ne!(code, Some(0));
        assert!(out.contains("TS2322"), "{out}");

        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }
}

#[test]
fn cli_stat_skip_off_switch_disables_reads_and_writes() {
    let (dir, cache_dir) = scratch("off-switch");
    write_file(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    write_file(&dir, "src/a.ts", "export const a: number = 1;\n");
    wait_past_racy_window();

    for off_val in ["", "0", "off", "OFF", "none", "None"] {
        let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--noEmit", "--incremental", "--pretty", "false", "--extendedDiagnostics"])
            .env("TSRS_STAT_CACHE_DIR", off_val)
            .env("XDG_CACHE_HOME", &cache_dir)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&out.stdout);
        // Must not create any sidecar under XDG_CACHE_HOME when disabled.
        assert!(
            !cache_dir.join("tsrs/statcache").exists(),
            "TSRS_STAT_CACHE_DIR={off_val:?} must not write sidecars"
        );
        // Must not hit Case-0 zero-parse fast path.
        assert!(
            !stdout.contains("Parse time:            0.000s")
                && !stdout.contains("Types:                      0"),
            "TSRS_STAT_CACHE_DIR={off_val:?} should not take stat fast path:\n{stdout}"
        );
    }

    // Relative `XDG_CACHE_HOME` must be ignored (never creating a relative cache directory in cwd).
    let rel_home = dir.parent().unwrap().join("fake-home");
    fs::create_dir_all(&rel_home).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["--noEmit", "--incremental", "--pretty", "false"])
        .env_remove("TSRS_STAT_CACHE_DIR")
        .env("XDG_CACHE_HOME", "relative/xdg-cache")
        .env("HOME", &rel_home)
        .env("LOCALAPPDATA", &rel_home)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        !dir.join("relative").exists(),
        "relative XDG_CACHE_HOME must not create a directory under cwd"
    );

    let _ = fs::remove_dir_all(dir.parent().unwrap());
}

#[cfg(unix)]
#[test]
fn cli_stat_skip_overlapping_runs_never_hide_error() {
    use std::fmt::Write as _;
    use std::process::Stdio;

    let (dir, cache_dir) = scratch("overlap");
    write_file(&dir, "package.json", r#"{"name":"overlap-app"}"#);
    write_file(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    write_file(&dir, "src/a.ts", "export const a: number = 1;\n");
    for i in 0..800 {
        let mut body = String::new();
        let _ = writeln!(body, "export interface I{i} {{ a: number; b: string }}");
        let _ = writeln!(body, "export const f{i} = (x: I{i}): number => x.a + {i};");
        for _ in 0..20 {
            body.push_str("// padding padding padding padding\n");
        }
        write_file(&dir, &format!("src/d{}/f{i}.ts", i % 20), &body);
    }

    let bi_rel = "cache/x.tsbuildinfo";
    fs::create_dir_all(dir.join("cache")).unwrap();
    let args = ["--noEmit", "--incremental", "--tsBuildInfoFile", bi_rel];

    // Prime cache cleanly.
    wait_past_racy_window();
    assert_eq!(run_tsrs(&dir, &cache_dir, &args).0, Some(0));

    // Touch an unrelated file so P1 misses Case 0 and runs full incremental with `NotWritten`.
    write_file(&dir, "src/note.md", "trigger full path\n");
    wait_past_racy_window();

    // Pause P1 mid-load, break `src/a.ts`, let P2 detect TS2322 and write `.tsbuildinfo`, then
    // resume P1. P1 must NOT bind its clean output to P2's `.tsbuildinfo`!
    let p1 = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(args)
        .args(["--pretty", "false"])
        .env("TSRS_STAT_CACHE_DIR", &cache_dir)
        .current_dir(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(40));
    let pid = p1.id().to_string();
    let _ = Command::new("kill").args(["-STOP", &pid]).status();

    write_file(&dir, "src/a.ts", "export const a: string = 1;\n");
    let (p2_code, p2_out) = run_tsrs(&dir, &cache_dir, &args);
    assert_ne!(p2_code, Some(0), "P2 must report TS2322");
    assert!(p2_out.contains("TS2322"), "P2 output:\n{p2_out}");

    let _ = Command::new("kill").args(["-CONT", &pid]).status();
    let _ = p1.wait_with_output().unwrap();

    // Both an immediate run and a post-racy-window run must still report TS2322!
    let (p3_code, p3_out) = run_tsrs(&dir, &cache_dir, &args);
    assert_ne!(p3_code, Some(0), "P3 must still report TS2322");
    assert!(p3_out.contains("TS2322"), "P3 output:\n{p3_out}");

    wait_past_racy_window();
    let (p4_code, p4_out) = run_tsrs(&dir, &cache_dir, &args);
    assert_ne!(p4_code, Some(0), "P4 must still report TS2322");
    assert!(p4_out.contains("TS2322"), "P4 output:\n{p4_out}");

    let _ = fs::remove_dir_all(dir.parent().unwrap());
}

#[cfg(unix)]
#[test]
fn cli_stat_skip_edit_importing_dangling_symlink_then_creating_target() {
    use std::os::unix::fs::symlink;

    // 1. In-place edit adding a `// @ts-ignore` import of a pre-existing dangling symlink in an
    //    unchanged directory (`VerifiedReuse` active), then creating the symlink target.
    {
        let (dir, cache_dir) = scratch("dangling-edit-ignore");
        write_file(&dir, "package.json", r#"{"name":"app"}"#);
        write_file(
            &dir,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"files":["src/main.ts"]}"#,
        );
        write_file(&dir, "build/.keep", "");
        write_file(&dir, "src/main.ts", "export const n: number = 1;\n");
        symlink("../build/gen.ts", dir.join("src/gen.ts")).unwrap();

        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

        // In-place edit of `src/main.ts` leaves `src/` mtime unchanged -> `VerifiedReuse` runs.
        write_file(
            &dir,
            "src/main.ts",
            "// @ts-ignore\nimport { v } from './gen';\nexport const n: number = v;\n",
        );
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

        // Materialize the dangling symlink's target -> must invalidate and report TS2322!
        write_file(&dir, "build/gen.ts", "export const v: string = '';\n");
        let (code, out) = assert_matches_uncached(&dir, &cache_dir);
        assert_ne!(code, Some(0));
        assert!(out.contains("TS2322"), "expected TS2322 after target created:\n{out}");
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    // 2. In-place edit importing `dep` where `src/dep.d.ts` exists beside a pre-existing dangling
    //    `src/dep.ts` symlink, then creating the target of `src/dep.ts`.
    {
        let (dir, cache_dir) = scratch("dangling-edit-shadow");
        write_file(&dir, "package.json", r#"{"name":"app"}"#);
        write_file(
            &dir,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"files":["src/main.ts"]}"#,
        );
        write_file(&dir, "build/.keep", "");
        write_file(&dir, "src/dep.d.ts", "export declare const v: number;\n");
        write_file(&dir, "src/main.ts", "export const n: number = 1;\n");
        symlink("../build/dep.ts", dir.join("src/dep.ts")).unwrap();

        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

        write_file(
            &dir,
            "src/main.ts",
            "import { v } from './dep';\nexport const n: number = v;\n",
        );
        wait_past_racy_window();
        assert_eq!(assert_matches_uncached(&dir, &cache_dir).0, Some(0));

        write_file(&dir, "build/dep.ts", "export const v: string = '';\n");
        let (code, out) = assert_matches_uncached(&dir, &cache_dir);
        assert_ne!(code, Some(0));
        assert!(out.contains("TS2322"), "expected TS2322 after shadowing target created:\n{out}");
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }
}

#[cfg(unix)]
#[test]
fn cli_stat_skip_moved_folder_during_run_and_restored() {
    use std::fmt::Write as _;
    use std::process::Stdio;

    let (dir, cache_dir) = scratch("aba-cli");
    write_file(&dir, "package.json", r#"{"name":"aba"}"#);
    write_file(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[],"paths":{"@/*":["./vendor/packages/lib/src/*","./src/*"]}},"include":["src"]}"#,
    );
    write_file(&dir, "vendor/packages/lib/package.json", r#"{"name":"lib"}"#);
    write_file(&dir, "vendor/packages/lib/src/package.json", r#"{"name":"s"}"#);
    write_file(&dir, "vendor/packages/lib/src/dep.ts", "export const v: string = '';\n");
    write_file(&dir, "vendor/readme.md", "x\n");
    write_file(&dir, "src/dep.ts", "export const v: number = 1;\n");
    write_file(&dir, "src/e.ts", "export const e = 1;\n");
    write_file(&dir, "src/zz/main.ts", "import { v } from '@/dep';\nexport const n: number = v;\n");
    for i in 0..800 {
        let mut body = String::new();
        let _ = writeln!(body, "export const f{i} = {i};");
        for _ in 0..25 {
            body.push_str("// pad pad pad pad pad\n");
        }
        write_file(&dir, &format!("src/d{}/f{i}.ts", i % 20), &body);
    }

    let args = ["--noEmit", "--incremental", "--singleThreaded"];
    wait_past_racy_window();
    let (code0, out0) = run_tsrs(&dir, &cache_dir, &args);
    assert_ne!(code0, Some(0));
    assert!(out0.contains("TS2322"));

    // Edit unrelated `src/e.ts` in-place so the next run enters `VerifiedReuse`, then move
    // `vendor/packages` away mid-run and restore it right after the run ends.
    write_file(&dir, "src/e.ts", "export const e = 2;\n");
    wait_past_racy_window();
    let p = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(args)
        .args(["--pretty", "false"])
        .env("TSRS_STAT_CACHE_DIR", &cache_dir)
        .current_dir(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(25));
    fs::rename(dir.join("vendor/packages"), dir.join("vendor/moved")).unwrap();
    let _ = p.wait_with_output().unwrap();
    fs::rename(dir.join("vendor/moved"), dir.join("vendor/packages")).unwrap();

    // Subsequent incremental runs must match uncached (TS2322 must NOT be hidden!).
    let (code2, out2) = assert_matches_uncached(&dir, &cache_dir);
    assert_ne!(code2, Some(0));
    assert!(out2.contains("TS2322"), "after ABA restore, run 2 must report TS2322:\n{out2}");
    let (code3, out3) = assert_matches_uncached(&dir, &cache_dir);
    assert_ne!(code3, Some(0));
    assert!(out3.contains("TS2322"), "after ABA restore, run 3 must report TS2322:\n{out3}");

    let _ = fs::remove_dir_all(dir.parent().unwrap());
}
