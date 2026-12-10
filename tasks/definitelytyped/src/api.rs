use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use base64::Engine;
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use tsrs_api_codec::format::HEADER_OFFSET_SOURCE_FILE_ID;
use tsrs_api_codec::{DecodedNode, decode_nodes_with_callback};
use tsrs_ast::{Kind, Node, SourceFile};
use tsrs_core::P;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A small client for the pinned TypeScript 7 JSON-RPC API. Each package owns a
/// process, so a crashed checker cannot poison another package's result.
pub struct Api {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u32,
}

pub(crate) struct SourceAst {
    decoded: DecodedNode,
    /// Each node's record index in the encoded AST, which request node handles must name.
    indices: FxHashMap<P<Node>, usize>,
    /// The server's node id for this file, which request node handles must also name.
    source_file_id: u64,
}

impl SourceAst {
    pub(crate) fn file(&self) -> P<SourceFile> {
        self.decoded.root().as_source_file_p()
    }

    /// The request form of a node handle, `"<index>.#<sourceFileID>"`.
    pub(crate) fn handle(&self, node: P<Node>) -> String {
        format!("{}.#{}", self.indices.get(&node).copied().unwrap_or(0), self.source_file_id)
    }
}

impl Api {
    pub(crate) fn start(binary: &Path, cwd: &Path) -> Result<Self> {
        let mut child = Command::new(binary)
            .args(["--api", "--async", "--cwd"])
            .arg(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child.stdin.take().ok_or("API stdin unavailable")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("API stdout unavailable")?);
        Ok(Self { child, stdin, stdout, next_id: 1 })
    }

    pub(crate) fn request(&mut self, method: &str, params: &Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        }))?;
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len())?;
        self.stdin.write_all(&body)?;
        self.stdin.flush()?;

        let mut length = None;
        loop {
            let mut line = String::new();
            if self.stdout.read_line(&mut line)? == 0 {
                return Err(format!("{method}: API process closed stdout").into());
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some(value) = line.trim().strip_prefix("Content-Length: ") {
                length = Some(value.parse::<usize>()?);
            }
        }
        let length = length.ok_or("API response has no Content-Length")?;
        if length > 256 * 1024 * 1024 {
            return Err("API response exceeds 256 MiB".into());
        }
        let mut bytes = vec![0; length];
        self.stdout.read_exact(&mut bytes)?;
        let response: Value = serde_json::from_slice(&bytes)?;
        if response["id"].as_u64() != Some(u64::from(id)) {
            return Err(format!("{method}: unexpected API response ID: {}", response["id"]).into());
        }
        if !response["error"].is_null() {
            return Err(format!("{method}: {}", response["error"]["message"]).into());
        }
        Ok(response["result"].clone())
    }

    pub(crate) fn snapshot(&mut self, configs: &[String]) -> Result<(u64, Vec<Value>)> {
        let response = self.request("createSnapshot", &json!({ "openProjects": configs }))?;
        let snapshot = response["snapshot"].as_u64().ok_or("missing snapshot ID")?;
        let projects = response["projects"].as_array().ok_or("missing projects")?.clone();
        Ok((snapshot, projects))
    }

    pub(crate) fn source_ast(
        &mut self,
        snapshot: u64,
        project: u64,
        file: &str,
    ) -> Result<SourceAst> {
        let response = self.request(
            "getSourceFile",
            &json!({ "snapshot": snapshot, "project": project, "file": file }),
        )?;
        let data = response["data"].as_str().ok_or("source file has no AST data")?;
        let data = base64::engine::general_purpose::STANDARD.decode(data)?;
        let source_file_id = data
            .get(HEADER_OFFSET_SOURCE_FILE_ID..HEADER_OFFSET_SOURCE_FILE_ID + 8)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u64::from_le_bytes)
            .ok_or("source file AST has no header")?;
        let mut indices = FxHashMap::default();
        let decoded = decode_nodes_with_callback(
            &data,
            Some(&mut |node, index| {
                indices.entry(node).or_insert(index);
            }),
        )?;
        if decoded.root().kind() != Kind::SourceFile {
            return Err("source file AST has no SourceFile root".into());
        }
        Ok(SourceAst { decoded, indices, source_file_id })
    }
}

impl Drop for Api {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
