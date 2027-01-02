use std::path::Path;
use std::process::{Command, Stdio};

// A manifest that puts an @types package in the project, the way an install without a
// node_modules tree does, so the automatic type directives have a type root to read.
const MANIFEST: &str = "const RAW_RUNTIME_STATE = '{\"dependencyTreeRoots\": [{\"name\": \"project\", \"reference\": \"workspace:.\"}], \"enableTopLevelFallback\": false, \"fallbackPool\": [], \"fallbackExclusionList\": [], \"packageRegistryData\": [[\"\", [[\"\", {\"packageLocation\": \"./\", \"packageDependencies\": [[\"@types/dep\", \"npm:1.0.0\"]], \"linkType\": \"SOFT\"}]]], [\"@types/dep\", [[\"npm:1.0.0\", {\"packageLocation\": \"./cache/node_modules/@types/dep/\", \"packageDependencies\": [], \"linkType\": \"HARD\"}]]]]}';";

fn write(dir: &Path, rel: &str, body: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// A program with a referenced project and automatic type directives: the reference's output
/// declarations make the file loader read its files through a declaration-faking host, and the
/// type roots make it ask that host's file system for a directory listing.
fn write_fixture(dir: &Path) {
    write(dir, ".pnp.cjs", MANIFEST);
    write(
        dir,
        "cache/node_modules/@types/dep/package.json",
        "{\"name\": \"@types/dep\", \"types\": \"index.d.ts\"}",
    );
    write(dir, "cache/node_modules/@types/dep/index.d.ts", "declare const dep: number;\n");
    write(
        dir,
        "tsconfig.json",
        "{\"files\": [\"src/index.ts\"], \"references\": [{\"path\": \"./lib\"}], \"compilerOptions\": {\"types\": [\"*\"], \"composite\": true, \"declaration\": true, \"outDir\": \"dist\"}}",
    );
    write(
        dir,
        "src/index.ts",
        "import { value } from \"../lib\";\nexport const x: number = value + dep;\n",
    );
    write(
        dir,
        "lib/tsconfig.json",
        "{\"files\": [\"index.ts\"], \"compilerOptions\": {\"composite\": true, \"outDir\": \"dist\"}}",
    );
    write(dir, "lib/index.ts", "export const value = 1;\n");
}

#[test]
fn pnp_for_a_file_passed_from_outside_the_project() {
    let dir = std::env::temp_dir().join(format!("tsrs-pnp-file-{}", std::process::id()));
    write_fixture(&dir);
    write(&dir, "src/only.ts", "import 'dep';\nexport const n: number = dep;\n");
    let output = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["--ignoreConfig", "--noEmit"])
        .arg(dir.join("src/only.ts"))
        .current_dir(dir.parent().unwrap())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

/// A program with a referenced project and a manifest type root builds cleanly.
///
/// Regression pin for the declaration-faking host's directory-listing handling when automatic type
/// directives run on a referenced project with a Plug'n'Play manifest type root.
#[test]
fn pnp_build_with_references_and_type_roots() {
    let dir = std::env::temp_dir().join(format!("tsrs-refs-types-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_fixture(&dir);

    let output = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .arg("--build")
        .arg(dir.join("tsconfig.json"))
        .current_dir(dir.parent().unwrap())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        output.status.success(),
        "build failed: {:?}\n{}\n{stderr}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !stderr.contains("should not be called by resolver") && !stderr.contains("panicked"),
        "the build reached the declaration-faking host: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
