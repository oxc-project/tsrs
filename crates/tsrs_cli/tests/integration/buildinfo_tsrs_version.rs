// tsgo does not reuse a `.tsbuildinfo` written by another TypeScript version, and tsrs also does not reuse one written
// by another tsrs build: two builds on one TypeScript version, even of one release, can report different diagnostics
// for unchanged files. `tsrsVersion` names the build (release, TypeScript commit and tsrs commit). Each test rewrites
// the cache as a build that found no error in `a.ts`, which has one. With this build's `tsrsVersion` the cache is
// reused and hides the error; with another build's, or none (tsgo's and older releases' files), `a.ts` is checked again.
// A build that names no tsrs commit, such as one from a source archive, checks `a.ts` again even with its own
// `tsrsVersion`, and `--build --verbose` says that version names no commit.

use std::path::{Path, PathBuf};
use std::process::Command;

use tsrs_core::json::{self, JsonMap, Value};

const ERROR: &str = "a.ts(1,14): error TS2322: Type 'string' is not assignable to type 'number'.";
const RELEASE: &str = env!("CARGO_PKG_VERSION");

fn scratch(name: &str, compiler_options: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("tsrs-buildinfo-tsrs-version-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(
            r#"{{"compilerOptions":{{"incremental":true,"lib":["es5"],"types":[],{compiler_options}}},"files":["a.ts"]}}"#
        ),
    )
    .unwrap();
    std::fs::write(dir.join("a.ts"), "export const a: number = \"a\";\n").unwrap();
    dir
}

fn tsrs(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(args)
        .args(["--pretty", "false", "--singleThreaded"])
        .current_dir(dir)
        .env("TSRS_STAT_CACHE_DIR", crate::test_stat_cache_dir())
        .env_remove("TSRS_FAST")
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read_build_info(dir: &Path) -> JsonMap {
    let text = std::fs::read_to_string(dir.join("tsconfig.tsbuildinfo")).unwrap();
    match json::unmarshal(&text).unwrap() {
        Value::Object(o) => o,
        other => panic!("tsbuildinfo is not an object: {other:?}"),
    }
}

fn string_field(o: &JsonMap, key: &str) -> String {
    match o.get(key) {
        Some(Value::String(s)) => s.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

// Rewrites the build info as a build that reported nothing for `a.ts` would have written it, with `tsrs_version`
// as its `tsrsVersion` (`None` leaves the key out, as tsgo and earlier releases do).
fn write_clean_cache(dir: &Path, tsrs_version: Option<&str>) {
    let mut o = read_build_info(dir);
    for key in ["errors", "checkPending", "semanticErrors"] {
        o.shift_remove(key);
    }
    if let Some(Value::Array(entries)) = o.get_mut("semanticDiagnosticsPerFile") {
        // A bare file id is a file not checked yet; `[id, diagnostics]` is a file with diagnostics.
        entries.retain(|entry| !matches!(entry, Value::Array(_)));
        if entries.is_empty() {
            o.shift_remove("semanticDiagnosticsPerFile");
        }
    }
    match tsrs_version {
        Some(version) => {
            o.insert("tsrsVersion", Value::String(version.to_string()));
        }
        None => {
            o.shift_remove("tsrsVersion");
        }
    }
    std::fs::write(dir.join("tsconfig.tsbuildinfo"), json::marshal(&Value::Object(o)).unwrap())
        .unwrap();
}

// The commit of the tsrs checkout these tests run in, or `None` outside one: no Git, a repository whose HEAD does not
// hold the crates, or packaged crates, whose `.cargo_vcs_info.json` names the commit even inside another repository.
fn checkout_head() -> Option<String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    if manifest.join(".cargo_vcs_info.json").exists()
        || manifest.join("../tsrs_incremental/.cargo_vcs_info.json").exists()
    {
        return None;
    }
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    git(&["cat-file", "-e", "HEAD:crates/tsrs_incremental/Cargo.toml"])?;
    git(&["rev-parse", "HEAD"])
}

struct Identities {
    // This build's `tsrsVersion`, written by a first run.
    current: String,
    // What a second run of this build reuses: its own cache, unless it names no tsrs commit.
    reused: Option<String>,
    // What it checks again: another commit of this release and TypeScript commit, another release, none, and its own
    // when it names no tsrs commit.
    rechecked: Vec<Option<String>>,
}

// A build that names its tsrs commit reuses its own cache, and one built in a tsrs checkout names the checkout's HEAD.
// A build that names none (a source archive, a copy inside another repository, Git before 2.31, a branch that points
// at another branch) ends in `.unknown`.
fn identities(dir: &Path) -> Identities {
    let current = string_field(&read_build_info(dir), "tsrsVersion");
    let version = tsrs(dir, &["--version"]).1;
    let pin =
        version.split("microsoft/TypeScript@").nth(1).and_then(|s| s.split(')').next()).unwrap();
    let build = format!("{RELEASE}+ts.{pin}");
    let other_commit = format!("{build}.git.000000000000");
    let other_release = current.replacen(RELEASE, "7.1.0-beta.tsrs0", 1);
    let mut rechecked = vec![Some(other_commit), Some(other_release), None];
    let reused = if tsrs_incremental::reuses_own_build_info() {
        match checkout_head() {
            Some(head) => assert_eq!(current, format!("{build}.git.{}", &head[..12]), "{version}"),
            None => assert!(current.starts_with(&format!("{build}.git.")), "{current}"),
        }
        Some(current.clone())
    } else {
        assert_eq!(current, format!("{build}.unknown"), "{version}");
        rechecked.push(Some(current.clone()));
        None
    };
    Identities { current, reused, rechecked }
}

#[test]
fn incremental_rechecks_a_cache_from_another_build() {
    let dir = scratch("incremental", r#""noEmit":true"#);
    let (status, stdout) = tsrs(&dir, &["-p", "."]);
    assert_eq!(stdout, format!("{ERROR}\n"));
    assert_ne!(status, Some(0));
    let Identities { current, reused, rechecked } = identities(&dir);

    if let Some(written) = reused {
        write_clean_cache(&dir, Some(&written));
        assert_eq!(
            tsrs(&dir, &["-p", "."]),
            (Some(0), String::new()),
            "a second run of this build reuses its cache"
        );
    }

    for written in rechecked {
        write_clean_cache(&dir, written.as_deref());
        assert_eq!(tsrs(&dir, &["-p", "."]), (status, format!("{ERROR}\n")), "{written:?}");
        assert_eq!(string_field(&read_build_info(&dir), "tsrsVersion"), current, "{written:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn build_rebuilds_a_project_from_another_build() {
    let dir = scratch("build", r#""outDir":"out","tsBuildInfoFile":"tsconfig.tsbuildinfo""#);
    let (status, stdout) = tsrs(&dir, &["-b", "."]);
    assert_eq!(stdout, format!("{ERROR}\n"));
    assert_ne!(status, Some(0));
    let typescript = string_field(&read_build_info(&dir), "version");
    let Identities { current, reused, rechecked } = identities(&dir);

    if let Some(written) = reused {
        write_clean_cache(&dir, Some(&written));
        let (status_reused, stdout) = tsrs(&dir, &["-b", ".", "--verbose"]);
        assert_eq!(status_reused, Some(0), "{stdout}");
        assert!(stdout.contains("Project 'tsconfig.json' is up to date"), "{stdout}");
        assert!(!stdout.contains("error"), "{stdout}");
    }

    for written in rechecked {
        write_clean_cache(&dir, written.as_deref());
        let (status_rebuilt, stdout) = tsrs(&dir, &["-b", ".", "--verbose"]);
        assert_eq!(status_rebuilt, status, "{stdout}");
        // A build that names no tsrs commit says so rather than reporting its own version twice.
        let reason = if written.as_deref() == Some(current.as_str()) {
            format!("tsrs version '{current}' names no commit, so buildinfo files are never reused")
        } else {
            let reported = written.as_deref().unwrap_or(&typescript);
            format!(
                "output for it was generated with version '{reported}' that differs with current version '{current}'"
            )
        };
        assert!(
            stdout.contains(&format!("Project 'tsconfig.json' is out of date because {reason}")),
            "{stdout}"
        );
        assert!(stdout.contains(ERROR), "{stdout}");
        assert_eq!(string_field(&read_build_info(&dir), "tsrsVersion"), current, "{written:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn incremental_diagnostics_use_go_json_replacements_only_after_cache_reuse() {
    let dir = scratch("surrogate", r#""noEmit":true,"strict":true"#);
    let marker = "\u{FDD0}\u{FDE0}\u{FDE0}";
    std::fs::write(
        dir.join("a.ts"),
        format!("declare const o: {{}};\no[\"\\uD800\\uD801\"];\no[\"{marker}\"];\nexport {{ x }} from \"./\\uD800\";\n"),
    ).unwrap();
    let (status, fresh) = tsrs(&dir, &["-p", "."]);
    assert_eq!(status, Some(2), "{fresh}");
    assert!(fresh.contains("Property '�' does not exist"), "{fresh}");
    assert!(fresh.contains(&format!("Property '{marker}' does not exist")), "{fresh}");
    assert!(fresh.contains("Cannot find module './�'"), "{fresh}");
    let info = std::fs::read_to_string(dir.join("tsconfig.tsbuildinfo")).unwrap();
    assert!(info.contains(r#""messageArgs":["������","{}"]"#));
    assert!(info.contains(r#""messageArgs":["./���"]"#));
    if tsrs_incremental::reuses_own_build_info() {
        let cached = fresh.replace("Property '�'", "Property '������'").replace("'./�'", "'./���'");
        assert_eq!(tsrs(&dir, &["-p", "."]), (status, cached));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
