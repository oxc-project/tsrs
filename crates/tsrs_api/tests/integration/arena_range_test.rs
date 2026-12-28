// The compressed-pointer range (tsrs_core reserve.rs): one 32 GiB block of address space holds the arena data of
// every open project. What a snapshot of many projects takes of it. The range is process-wide, so the test runs
// alone in its own process.
#![cfg(unix)]
use crate::common::*;
use std::fmt::Write;
use tsrs_api::Handler;
use tsrs_core::json::Value;
use tsrs_core::ptr::reserve_stats;

fn arr(v: &Value) -> &[Value] {
    match v {
        Value::Array(a) => a,
        _ => panic!("{v:?}"),
    }
}

fn open_projects(s: &tsrs_api::Session<'_>, configs: &[String]) -> Result<Value, String> {
    let list: Vec<String> = configs.iter().map(|c| quote(c)).collect();
    let params = format!("{{\"openProjects\":[{}]}}", list.join(","));
    match s.handle_request("createSnapshot", params.as_bytes()) {
        Ok(tsrs_api::Response::Json(text)) => Ok(tsrs_core::json::unmarshal(&text).unwrap()),
        Ok(r) => panic!("unexpected response {r:?}"),
        Err(e) => Err(e.to_string()),
    }
}

/// Projects `p0`, `p1`, ...: a tsconfig and `files` modules, each of `lines` declarations, in a chain of imports;
/// the last module assigns a string to a number (one error, TS2322). Returns the tsconfig paths.
fn write_projects(dir: &TempDir, projects: usize, files: usize, lines: usize) -> Vec<String> {
    (0..projects)
        .map(|p| {
            for f in 0..files {
                let mut text = if f == 0 {
                    String::new()
                } else {
                    format!("import {{ f{p}_{prev}_0 }} from \"./m{prev}\";\n", prev = f - 1)
                };
                for l in 0..lines {
                    writeln!(
                        text,
                        "export function f{p}_{f}_{l}(a: string, b: number): number {{ return a.length + b * {l}; }}"
                    )
                    .unwrap();
                }
                if f == files - 1 {
                    text.push_str("export const wrong: number = \"text\";\n");
                }
                dir.write(&format!("p{p}/m{f}.ts"), &text);
            }
            dir.write(
                &format!("p{p}/tsconfig.json"),
                r#"{ "compilerOptions": { "strict": true, "noEmit": true }, "include": ["*.ts"] }"#,
            )
        })
        .collect()
}

/// Every open project keeps the memory regions its program was built in. A region whose first chunk is larger than
/// a quarter of a slab takes a slab of its own, which counts in full against the range: with 1 MiB first chunks,
/// one per loader thread of every program, kibana's 1,610 projects ran out of the 32 GiB with 5 GiB of it used
/// (#1357). Small projects must take well under 1 MiB each.
#[test]
fn many_small_projects_in_one_snapshot_take_little_of_the_range() {
    tsrs_compiler::with_session(|db| {
        // A fixed worker pool: what each thread takes once (its slabs, its arena) must be paid before the count.
        if !crate::isolated::in_child_with_env(
            "arena_range_test::many_small_projects_in_one_snapshot_take_little_of_the_range",
            &[("RAYON_NUM_THREADS", "4")],
        ) || reserve_stats().is_none()
        {
            return;
        }
        let dir = TempDir::new("range-small");
        let configs = write_projects(&dir, 200, 3, 5);
        let s = server(db, &dir.dir(), false);
        // The first 100 parse the default libraries, which the others share, and give every loader thread its slabs.
        open_projects(&s, &configs[..100]).unwrap();
        let (before, _) = reserve_stats().unwrap();
        let r = open_projects(&s, &configs[100..]).unwrap();
        assert_eq!(arr(get(&r, "projects")).len(), 100);
        let (after, _) = reserve_stats().unwrap();
        let per_project = (after - before) / 100;
        assert!(
            per_project < 1 << 20,
            "each small project took {} KiB of the range",
            per_project >> 10
        );
    });
}
