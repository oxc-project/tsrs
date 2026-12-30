use std::process::Command;
use std::sync::Arc;

use tsrs_compiler::{Context, ProgramOptions, new_compiler_host, new_program};
use tsrs_core::P;
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, bundled, vfstest};

struct ConfigHost(Arc<dyn FS>);

impl ParseConfigHost for ConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.0
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

/// With `--fast`, a type query that hits the flow limit (TS2563) in `big.ts` before the checker has checked any file
/// does not hide the error of `next.ts`, the first file it then checks. The `flow-limit-does-not-leak-into-next-file`
/// case covers a limit hit while checking. Runs in a child process: fast mode applies to a whole process.
#[test]
fn flow_limit_of_a_query_does_not_leak_into_the_first_checked_file() {
    const CHILD: &str = "TSRS_FLOW_LIMIT_QUERY";
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "flow_limit_of_a_query_does_not_leak_into_the_first_checked_file",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("TSRS_FAST", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed;"), "the child ran no test:\n{stdout}");
        return;
    }
    let big = format!("const data = [];\n{}data;\n", "data[0] = 0;\n".repeat(2001));
    let next = "export function f(x: string | number) {
  if (typeof x === \"string\") {
    const n: number = x;
    return n;
  }
  return 0;
}
";
    let config = r#"{"compilerOptions":{"strict":true,"noEmit":true,"singleThreaded":true,"types":[]},"files":["big.ts","next.ts"]}"#;
    let files = [("/big.ts", big.as_str()), ("/next.ts", next), ("/tsconfig.json", config)];
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(files, true))));
    let host = new_compiler_host("/", Arc::clone(&fs), &bundled::lib_path(), None, None, None);
    let config_host: &'static ConfigHost = Box::leak(Box::new(ConfigHost(fs)));
    let (parsed, _) = tsoptions::get_parsed_command_line_of_config_file(
        "/tsconfig.json",
        None,
        None,
        config_host,
        None,
    );
    let ctx = Context::default();
    let program = new_program(&ctx, ProgramOptions::new(P::new(parsed.unwrap()), host)).unwrap();
    program.bind_source_files();
    let big = program.get_source_file("/big.ts").unwrap();
    let last = *big.statements().nodes().last().unwrap();
    program.get_type_checker_for_file(&ctx, big).get_type_at_location(last.expression().unwrap());
    let codes = |file: &str| -> Vec<_> {
        program
            .get_semantic_diagnostics(&ctx, program.get_source_file(file))
            .iter()
            .map(|d| d.code())
            .collect()
    };
    assert_eq!(codes("/next.ts"), [2322]);
    assert_eq!(codes("/big.ts"), [2563]);
}
