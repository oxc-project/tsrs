// Go's `runAPI` (cmd/tsc/api.go) passes `tspath.ToRootedDirectoryPath(flags.cwd, system.cwd)` to the server: a trailing
// `/` is dropped and a relative `--cwd` resolves against the process directory. tsrs kept the flag text, so
// `initialize` answered `<dir>/` or the relative text, and a relative containing directory later panicked with
// `vfs: path "..." is not absolute`. `ResolveModuleNameResult.ResolvedModule` is `omitempty` (internal/api/proto.go),
// so an unresolved name answers `{}`, where tsrs answered `{"resolvedModule":null}`. The test starts
// `tsrs --api --async` as a child process; the expected text comes from the same requests to `tsgo --api --async`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

fn scratch(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsrs-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    dir
}

/// A `tsrs --api --async` child process. The protocol is JSON-RPC 2.0 with `Content-Length` framing.
struct ApiServer {
    child: Child,
    stdin: ChildStdin,
    frames: Receiver<String>,
    next_id: u64,
}

impl ApiServer {
    /// Starts the server in `process_dir` (also its `PWD`, so a symlinked temporary directory keeps its spelling).
    fn start(process_dir: &Path, cwd: &str) -> ApiServer {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--api", "--async", "--cwd", cwd, "--useCaseSensitiveFileNames=true"])
            .current_dir(process_dir)
            .env("PWD", process_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, frames) = channel();
        std::thread::spawn(move || {
            loop {
                let mut length = None;
                loop {
                    let mut line = String::new();
                    if stdout.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length:") {
                        length = value.trim().parse::<usize>().ok();
                    }
                }
                let mut body = vec![0u8; length.unwrap()];
                if stdout.read_exact(&mut body).is_err() {
                    return;
                }
                if tx.send(String::from_utf8_lossy(&body).into_owned()).is_err() {
                    return;
                }
            }
        });
        ApiServer { child, stdin, frames, next_id: 0 }
    }

    /// Sends one request and returns the response text after `{"jsonrpc":"2.0","id":N,` without
    /// the closing brace, that is `"result":...` or `"error":...`.
    fn call(&mut self, method: &str, params: &str) -> String {
        self.next_id += 1;
        let id = self.next_id;
        let body =
            format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        self.stdin.flush().unwrap();
        let prefix = format!(r#"{{"jsonrpc":"2.0","id":{id},"#);
        loop {
            let frame = self
                .frames
                .recv_timeout(Duration::from_secs(120))
                .unwrap_or_else(|_| panic!("no response to `{method}`"));
            if let Some(rest) = frame.strip_prefix(&prefix) {
                return rest.strip_suffix('}').unwrap_or(rest).to_string();
            }
        }
    }
}

impl Drop for ApiServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn path_text(dir: &Path) -> String {
    dir.to_string_lossy().replace('\\', "/")
}

fn resolved(file: &str) -> String {
    format!(
        r#""result":{{"resolvedModule":{{"resolvedFileName":"{file}","extension":".ts","resolvedUsingTsExtension":false,"resolvedUsingExtraExtensions":false,"isExternalLibraryImport":false}}}}"#
    )
}

/// Answers to `initialize`, then `resolveModuleName` of `./a` and `./missing` from `containing`.
fn exchange(process_dir: &Path, cwd: &str, containing: &str) -> [String; 3] {
    let mut server = ApiServer::start(process_dir, cwd);
    let initialize = server.call("initialize", "null");
    let resolver = server.call("createModuleResolver", r#"{"compilerOptions":{}}"#);
    let resolver = resolver.strip_prefix(r#""result":"#).unwrap_or_else(|| panic!("{resolver}"));
    let resolve = |server: &mut ApiServer, name: &str| {
        let params = format!(
            r#"{{"resolver":{resolver},"moduleName":"{name}","containingDirectory":"{containing}"}}"#
        );
        server.call("resolveModuleName", &params)
    };
    let found = resolve(&mut server, "./a");
    let missing = resolve(&mut server, "./missing");
    [initialize, found, missing]
}

#[test]
fn cwd_is_rooted_like_go() {
    let dir = scratch("api-cwd-rooted", &[("sub/a.ts", "export const a = 1;\n")]);
    let root = path_text(&dir);
    let initialized =
        |cwd: &str| format!(r#""result":{{"caseSensitivity":1,"currentDirectory":"{cwd}"}}"#);
    let sub = format!("{root}/sub");

    let trailing_slash = exchange(&dir, &format!("{sub}/"), &sub);
    let relative = exchange(&dir, "sub/../sub", ".");
    let dot = exchange(&dir, ".", "sub");
    let _ = std::fs::remove_dir_all(&dir);

    let found = resolved(&format!("{sub}/a.ts"));
    let expected = |cwd: &str| [initialized(cwd), found.clone(), r#""result":{}"#.to_string()];
    assert_eq!(trailing_slash, expected(&sub), "--cwd <dir>/");
    assert_eq!(relative, expected(&sub), "--cwd sub/../sub");
    assert_eq!(dot, expected(&root), "--cwd .");
}
