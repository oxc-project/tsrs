//! Projects that Yarn installed with Plug'n'Play: no `node_modules`, and packages in ZIP archives.

use std::io::{Cursor, Write};

use tsrs_core::json::Value;
use tsrs_lint::protocol::object;

use crate::incremental::Project;

fn archive(files: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in files {
        writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// A manifest in which the project depends on each package, and a package has no dependencies.
fn manifest(packages: &[(&str, &str)]) -> String {
    let dependencies: Vec<String> =
        packages.iter().map(|(name, _)| format!(r#"["{name}","npm:1"]"#)).collect();
    let locations: Vec<String> = packages
        .iter()
        .map(|(name, location)| {
            format!(r#",["{name}",[["npm:1",{{"packageLocation":"{location}"}}]]]"#)
        })
        .collect();
    format!(
        r#"{{"dependencyTreeRoots":[{{"name":"app","reference":"workspace:."}}],"packageRegistryData":[["app",[["workspace:.",{{"packageLocation":"./","packageDependencies":[{}]}}]]]{}]}}"#,
        dependencies.join(","),
        locations.concat()
    )
}

#[test]
fn types_and_configs_come_from_the_archives() {
    let mut project = Project::new(
        "yarn-archives",
        &["no-floating-promises"],
        &[("src/a.ts", "import { load, send } from 'pkg';\nload();\nsend();\nambient();\n")],
    );
    project
        .write("tsconfig.json", r#"{"extends":"shared-config/tsconfig.json","include":["src"]}"#);
    project.write(
        ".pnp.data.json",
        &manifest(&[
            ("pkg", "./.yarn/cache/pkg.zip/node_modules/pkg/"),
            ("@types/ambient", "./.yarn/cache/ambient.zip/node_modules/@types/ambient/"),
            ("shared-config", "./.yarn/cache/config.zip/node_modules/shared-config/"),
        ]),
    );
    project.write_bytes(
        ".yarn/cache/pkg.zip",
        &archive(&[
            ("node_modules/pkg/package.json", r#"{"name":"pkg","exports":{".":"./index.d.ts"}}"#),
            (
                "node_modules/pkg/index.d.ts",
                "export declare function load(): Promise<string>;\nexport declare function send(): Promise<void>;\n",
            ),
        ]),
    );
    project.write_bytes(
        ".yarn/cache/ambient.zip",
        &archive(&[
            ("node_modules/@types/ambient/package.json", r#"{"name":"@types/ambient"}"#),
            (
                "node_modules/@types/ambient/index.d.ts",
                "declare function ambient(): Promise<void>;\n",
            ),
        ]),
    );
    project.write_bytes(
        ".yarn/cache/config.zip",
        &archive(&[
            ("node_modules/shared-config/package.json", r#"{"name":"shared-config"}"#),
            (
                "node_modules/shared-config/tsconfig.json",
                r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","types":["ambient"]}}"#,
            ),
        ]),
    );

    let text = project.lint().text();
    assert_eq!(text.matches("no-floating-promises").count(), 3, "{text}");
    assert!(!text.contains("TS2"), "{text}");

    // A rule option that names a package matches the files in its archive.
    let string = |text: &str| Value::String(text.into());
    project.rules[0].1 = object([(
        "allowForKnownSafeCalls",
        Value::Array(vec![object([
            ("from", string("package")),
            ("package", string("pkg")),
            ("name", string("load")),
        ])]),
    )]);
    let text = project.lint().text();
    assert_eq!(text.matches("no-floating-promises").count(), 2, "{text}");
}

#[test]
fn an_install_that_moves_a_package_lints_the_files_that_use_it() {
    let project = Project::new(
        "yarn-install",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { run } from 'pkg';\nrun();\n"),
            ("src/b.ts", "export const b = 1;\n"),
            (".yarn/unplugged/pkg-1/index.d.ts", "export declare function run(): void;\n"),
            (".yarn/unplugged/pkg-2/index.d.ts", "export declare function run(): Promise<void>;\n"),
            (".pnp.data.json", &manifest(&[("pkg", "./.yarn/unplugged/pkg-1/")])),
        ],
    );
    let before = project.lint();
    assert_eq!((before.linted, before.text().contains("no-floating-promises")), (Some(2), false));
    project.write(".pnp.data.json", &manifest(&[("pkg", "./.yarn/unplugged/pkg-2/")]));
    let after = project.lint();
    assert_eq!(after.linted, Some(1));
    assert!(after.text().contains("no-floating-promises"), "{}", after.text());

    // The install of the working directory applies if a file is outside of it.
    let other = Project::new("yarn-outside", &[], &[("src/c.ts", "export const c = 1;\n")]);
    let text = project.run_with(&[], &[project.sources(), other.sources()].concat(), &[]).text();
    assert!(text.contains("no-floating-promises"), "{text}");
}

#[test]
fn the_install_is_above_the_files_however_their_paths_are_written() {
    let project = Project::new(
        "yarn-nested",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { run } from 'pkg';\nrun();\n"),
            ("src/nested/b.ts", "export const b = 1;\n"),
            ("src/nested/.pnp.data.json", &manifest(&[])),
            (".yarn/unplugged/pkg/index.d.ts", "export declare function run(): Promise<void>;\n"),
            (".pnp.data.json", &manifest(&[("pkg", "./.yarn/unplugged/pkg/")])),
        ],
    );
    let nested = project.sources().pop().unwrap();
    let sources = [nested.clone(), nested.with_file_name("..").join("a.ts")];
    let text = project.run_with(&[], &sources, &[]).text();
    assert!(text.contains("no-floating-promises"), "{text}");
}
