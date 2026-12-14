use tsrs_lint::engine::{self, Options};
use tsrs_lint::payload::{Config, ConfiguredRule, Payload};

// Two projects list the built declaration file of a project they reference as a root file. With sources of referenced
// projects in use, that root is loaded as the referenced project's source file, which the request keeps for both
// programs. Its name is one of a predicted leaf (`.test.`), so parsed as a root of the first program it would get a
// file region that goes away with that program, and the second program would read a freed tree. The lint host parses
// such a file as a non-root (`Host::get_source_file`).
#[test]
fn a_referenced_source_rooted_by_two_programs_outlives_the_first() {
    // One thread: the programs run one after the other, so the second starts when the first has been freed.
    // Poisoned arenas: a freed region is filled and kept, so a read of the freed tree crashes.
    if !crate::isolated::in_child(
        "shared_leaf_files::a_referenced_source_rooted_by_two_programs_outlives_the_first",
        &[("TSRS_ARENA_POISON", "1"), ("RAYON_NUM_THREADS", "1")],
    ) {
        return;
    }
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let base = format!("{cwd}/target/lint-shared-leaf-files");
            let options = r#""module":"esnext","moduleResolution":"bundler","types":[]"#;
            let mut overrides = std::collections::BTreeMap::new();
            overrides.insert(
                format!("{base}/built/tsconfig.json"),
                format!(
                    r#"{{"compilerOptions":{{"composite":true,"outDir":"out",{options}}},"files":["value.test.ts"]}}"#
                ),
            );
            // A script, so the other projects reach `load` without an import: an import would load this file a second
            // way, as a non-root.
            overrides.insert(
                format!("{base}/built/value.test.ts"),
                "async function load() { return 1; }\n".into(),
            );
            overrides.insert(
                format!("{base}/built/out/value.test.d.ts"),
                "declare function load(): Promise<number>;\n".into(),
            );
            let mut file_paths = Vec::new();
            for project in ["a", "b"] {
                let dir = format!("{base}/{project}");
                overrides.insert(
                    format!("{dir}/tsconfig.json"),
                    format!(
                        r#"{{"compilerOptions":{{{options}}},"files":["main.ts","../built/out/value.test.d.ts"],"references":[{{"path":"../built"}}]}}"#
                    ),
                );
                overrides.insert(
                    format!("{dir}/main.ts"),
                    "export async function run() { await (await load()); }\n".into(),
                );
                file_paths.push(format!("{dir}/main.ts"));
            }
            let payload = Payload {
                configs: vec![Config {
                    file_paths,
                    rules: vec![ConfiguredRule {
                        name: "await-thenable".into(),
                        ..Default::default()
                    }],
                }],
                source_overrides: overrides.into_iter().collect(),
                ..Default::default()
            };
            let run = || {
                let mut output = Vec::new();
                engine::run(&payload, Options::default(), &cwd, &mut output).unwrap();
                output
            };
            let kept = run();
            // One frame for each project: the outer `await` of a number, whose type comes from the shared file's tree.
            let reported = String::from_utf8_lossy(&kept).matches(r#""rule":"await-thenable""#).count();
            assert_eq!(reported, 2);
            assert!(!String::from_utf8_lossy(&kept).contains("tsconfig-error"));
            tsrs_compiler::enable_file_regions(
                tsrs_compiler::LeafSettings {
                    mode: tsrs_compiler::LeafMode::Free,
                    stats: false,
                    every_file: false,
                },
                &cwd,
            );
            assert_eq!(run(), kept);
        })
        .unwrap()
        .join()
        .unwrap();
}
