#![forbid(unsafe_code)]

// session.go source-file handling: encodeSourceFileResponse, newSourceFileDescriptor, sourceFileNodeID,
// nodeHandleFrom / resolveNodeHandle, source-file leases (createSourceFile*, retainSourceFile,
// releaseSourceFile, getCachedSourceFile, getSymbolOfDeclaration) and getSourceFile / getConfigSourceFile.
//
// The address is a lookup hint only. A cached index checks both the owner and
// the root before reopening. Looking it up must not assign the file's lazy
// node id, which would change the encoder's sort order.

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, OnceLock};

use rustc_hash::FxHashMap;
use tsrs_api_codec::encoder::{self, SourceVisitor};
use tsrs_api_codec::{self as codec, NodeIndexError, NodeIndexTable};
use tsrs_ast::{Node, NodeId, SourceFile, SourceFileParseOptions};
use tsrs_compiler::{Program, ProgramSource};

use tsrs_core::json::Value;
use tsrs_core::{P, ScriptKind, binary_search_unique_func, tspath};
use tsrs_project::SourceFileLease;

use crate::batch::base64_encode;
use crate::handler::{ApiError, ApiResult, Response};
use crate::session::{Session, json_response};
use crate::wire::{Obj, Params, s};

#[derive(Default)]
pub(crate) struct SourceFileState<'db> {
    tables: Mutex<FxHashMap<usize, CachedIndex<'db>>>,
    leases: Mutex<FileLeases<'db>>,
}

/// Keep the program's graph handles private to the live session. Leased
/// files use the codec's index, scoped to the source file lease.
struct SessionIndex<'db> {
    nodes: Vec<Option<P<'db, Node<'db>>>>,
    sorted: OnceLock<Vec<NonZeroU32>>,
    snapshot: OnceLock<NodeIndexTable>,
}

impl<'db> SessionIndex<'db> {
    fn new(file: &SourceFile<'db>) -> Self {
        Self {
            nodes: Vec::with_capacity(file.node_count.get() + 2),
            sorted: OnceLock::new(),
            snapshot: OnceLock::new(),
        }
    }
}

impl<'db> SourceVisitor<'db> for SessionIndex<'db> {
    fn record(&mut self, node: Option<P<'db, Node<'db>>>) {
        self.nodes.push(node);
    }
}

struct CachedIndex<'db> {
    data: Arc<SessionIndex<'db>>,
}

impl<'db> CachedIndex<'db> {
    fn for_file<'file>(&self, file: &'file SourceFile<'db>) -> Option<ActiveIndex<'db, 'file>> {
        if self.data.nodes[1] != Some(file.as_node()) {
            return None;
        }
        Some(ActiveIndex { data: Arc::clone(&self.data), file })
    }
}

struct ActiveIndex<'db, 'file> {
    data: Arc<SessionIndex<'db>>,
    file: &'file SourceFile<'db>,
}

impl<'db, 'file> ActiveIndex<'db, 'file> {
    fn new(file: &'file SourceFile<'db>, data: SessionIndex<'db>) -> Self {
        Self { data: Arc::new(data), file }
    }
    fn node(&self, index: u32) -> Result<P<'db, Node<'db>>, NodeIndexError> {
        let index = NonZeroU32::new(index).ok_or(NodeIndexError::OutOfRange)?;
        self.data
            .nodes
            .get(index.get() as usize)
            .ok_or(NodeIndexError::OutOfRange)?
            .ok_or(NodeIndexError::NotNode)
    }

    fn get_index(&self, node: P<'db, Node<'db>>) -> u32 {
        let nodes = &self.data.nodes;
        let sorted = self.data.sorted.get_or_init(|| encoder::sorted_node_indices(nodes));
        let target = tsrs_ast::get_node_id(node);
        let (i, found) = binary_search_unique_func(sorted, |_, &index| {
            tsrs_ast::get_node_id(nodes[index.get() as usize].unwrap()).cmp(&target)
        });
        if found { sorted[i].get() } else { 0 }
    }
}

/// A request node scoped to the program that verified its file ID. Keeping
/// the table active also pins the corresponding parse region.
pub struct ResolvedNode<'db, 'program> {
    source: ProgramSource<'db, 'program>,
    active: ActiveIndex<'db, 'program>,
    index: u32,
}

fn program_file<'db, 'a>(
    program: &'a Program<'db>,
    id: NodeId,
) -> Option<(ProgramSource<'db, 'a>, &'a SourceFile<'db>)> {
    let source = program.source_file_by_node_id(id)?;
    let file = program.get_source_files().get(source.index_in(program)?)?.get();
    (file.api_node_id() == id).then_some((source, file))
}

impl<'db, 'program> ResolvedNode<'db, 'program> {
    /// Custom checker hosts can use their own handle format. Reopen the
    /// selected node by identity in this program's exact source version.
    pub fn from_ids(
        program: &'program Program<'db>,
        file_id: NodeId,
        node_id: NodeId,
    ) -> Option<Self> {
        let (source, file) = program_file(program, file_id)?;
        let data = encoder::visit_source(file, SessionIndex::new(file));
        // Leave unrelated lazy IDs unassigned. A shared node may occur more
        // than once, but all occurrences point to the same original node.
        let index = data
            .nodes
            .iter()
            .position(|node| node.and_then(tsrs_ast::get_assigned_node_id) == Some(node_id))?;
        Some(Self {
            source,
            active: ActiveIndex::new(file, data),
            index: u32::try_from(index).ok()?,
        })
    }

    pub fn belongs_to(&self, program: &Program<'db>) -> bool {
        self.source.index_in(program).is_some()
    }

    pub fn view(&self) -> codec::NodeView<'_> {
        // Checker and printer calls never materialize a public snapshot.
        // The cached index must never keep its own region alive. Removing
        // the lease lets the region callback evict both representations.
        self.active
            .data
            .snapshot
            .get_or_init(|| codec::build_node_index_table(self.active.file).into_detached())
            .checked_node(self.index)
            .expect("validated node index")
    }

    pub(crate) fn for_checker(&self) -> P<'db, Node<'db>> {
        self.active.node(self.index).expect("validated node index")
    }
}

impl std::fmt::Debug for ResolvedNode<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.view().fmt(f)
    }
}

#[derive(Default)]
struct FileLeases<'db> {
    active: FxHashMap<u64, SourceFileLease<'db>>,
    closed: bool,
}

impl SourceFileState<'_> {
    pub(crate) fn has_leases(&self) -> bool {
        !self.leases.lock().unwrap().active.is_empty()
    }

    pub(crate) fn contains_lease(&self, id: u64) -> bool {
        self.leases.lock().unwrap().active.contains_key(&id)
    }

    pub(crate) fn release_all_leases(&self) {
        // Eviction can run region callbacks. Release the registry lock first.
        let active = {
            let mut leases = self.leases.lock().unwrap();
            leases.closed = true;
            std::mem::take(&mut leases.active)
        };
        drop(active);
    }
}

/// Go `sourceFileNodeID`.
pub(crate) fn source_file_node_id(file: &SourceFile<'_>) -> u64 {
    file.api_node_id().0
}

fn script_kind_from(n: u64) -> Option<ScriptKind> {
    Some(match n {
        0 => ScriptKind::Unknown,
        1 => ScriptKind::JS,
        2 => ScriptKind::JSX,
        3 => ScriptKind::TS,
        4 => ScriptKind::TSX,
        6 => ScriptKind::JSON,
        _ => return None,
    })
}

fn is_valid_create_script_kind(k: ScriptKind) -> bool {
    matches!(
        k,
        ScriptKind::JS | ScriptKind::JSX | ScriptKind::TS | ScriptKind::TSX | ScriptKind::JSON
    )
}

/// Go `newSourceFileDescriptor` as the wire object.
pub fn source_file_descriptor<'db>(file: P<'db, SourceFile<'db>>) -> Value {
    descriptor(
        file.parse_options(),
        codec::source_file_hash(&file),
        file.script_kind(),
        source_file_node_id(&file),
    )
}

pub(crate) fn leased_source_file_descriptor(file: codec::LeasedSource<'_, '_>) -> Value {
    descriptor(file.parse_options(), file.hash(), file.script_kind(), file.node_id())
}

fn descriptor(o: &SourceFileParseOptions, hash: String, kind: ScriptKind, node_id: u64) -> Value {
    let key = u32::from(o.external_module_indicator_options.jsx)
        | (u32::from(o.external_module_indicator_options.force) << 1);
    Obj::new()
        .set("fileName", s(o.file_name.clone()))
        .set("path", s(o.path.as_str()))
        .set("contentHash", s(hash))
        .set("parseOptionsKey", s(key.to_string()))
        .set("scriptKind", Value::Number(kind as i32 as f64))
        .set("nodeId", s(node_id.to_string()))
        .build()
}

/// `source_file_descriptor(file) == *descriptor` without building the descriptor: the same six members,
/// with equal values.
pub fn source_file_descriptor_matches<'db>(
    file: P<'db, SourceFile<'db>>,
    descriptor: &Value,
) -> bool {
    // Six distinct member names, each one of the descriptor's six, are exactly its members.
    let Value::Object(members) = descriptor else { return false };
    if members.len() != 6 {
        return false;
    }
    let o = file.parse_options();
    let key = u32::from(o.external_module_indicator_options.jsx)
        | (u32::from(o.external_module_indicator_options.force) << 1);
    let mut digits = [0u8; 32];
    members.iter().all(|(name, value)| {
        let text = match value {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        };
        match name {
            "fileName" => text == Some(o.file_name.as_str()),
            "path" => text == Some(o.path.as_str()),
            "contentHash" => text == Some(codec::source_file_hash_into(&file, &mut digits)),
            "parseOptionsKey" => {
                text.and_then(|k| k.parse::<u32>().ok().filter(|_| k.len() == 1)) == Some(key)
            }
            "scriptKind" => *value == Value::Number(file.script_kind() as i32 as f64),
            "nodeId" => text.is_some_and(|id| decimal_equals(id, source_file_node_id(&file))),
            _ => false,
        }
    })
}

/// Whether `text` is the decimal form of `n` (no sign or leading zeros), as `n.to_string()` would be.
fn decimal_equals(text: &str, n: u64) -> bool {
    !(text.len() > 1 && text.starts_with('0'))
        && text.bytes().all(|b| b.is_ascii_digit())
        && text.parse::<u64>() == Ok(n)
}

/// Go `SourceFileDescriptor.parseCacheKey`.
fn parse_cache_key(d: &Value) -> Result<tsrs_project::ParseCacheKey, String> {
    let p = Params(d);
    let hash = p.str("contentHash").map_err(|e| e.message)?;
    if hash.len() != 32 {
        return Err("content hash must contain 32 hexadecimal digits".to_string());
    }
    let hi =
        u64::from_str_radix(&hash[..16], 16).map_err(|e| format!("invalid content hash: {e}"))?;
    let lo =
        u64::from_str_radix(&hash[16..], 16).map_err(|e| format!("invalid content hash: {e}"))?;
    let key_text = p.str("parseOptionsKey").map_err(|e| e.message)?;
    let key: u32 = key_text
        .parse()
        .ok()
        .filter(|k| k & !3 == 0)
        .ok_or_else(|| format!("invalid parse options key {key_text:?}"))?;
    let sk = match p.get("scriptKind") {
        Value::Number(n) if n.fract() == 0.0 && *n >= 0.0 => script_kind_from(*n as u64),
        _ => None,
    };
    let sk = sk.filter(|k| is_valid_create_script_kind(*k)).ok_or_else(|| {
        format!(
            "invalid script kind {}",
            tsrs_core::json::marshal(p.get("scriptKind")).unwrap_or_default()
        )
    })?;
    let options = SourceFileParseOptions {
        file_name: p.str("fileName").map_err(|e| e.message)?.to_string(),
        path: tspath::Path::new(p.str("path").map_err(|e| e.message)?),
        external_module_indicator_options: tsrs_ast::ExternalModuleIndicatorOptions {
            jsx: key & 1 != 0,
            force: key & 2 != 0,
        },
    };
    Ok(tsrs_project::new_parse_cache_key(options, ((hi as u128) << 64) | lo as u128, sk))
}

fn source_file_encode_error(e: &codec::EncodeError) -> ApiError {
    ApiError::internal(format!("failed to encode source file: {e}"))
}

impl<'db> Session<'db> {
    /// Go `encoder.GetNodeIndexTable` (cached per live file; see the module comment).
    fn node_index_table<'file>(&self, file: &'file SourceFile<'db>) -> ActiveIndex<'db, 'file> {
        let addr = file.as_node().addr();
        if let Some(table) = self
            .source_files
            .tables
            .lock()
            .unwrap()
            .get(&addr)
            .and_then(|cached| cached.for_file(file))
        {
            return table;
        }
        let data = encoder::visit_source(file, SessionIndex::new(file));
        self.store_table(file, ActiveIndex::new(file, data))
    }

    /// Go `GetOrComputeData`: keeps an existing table for the file, else stores `table`.
    fn store_table<'file>(
        &self,
        file: &'file SourceFile<'db>,
        table: ActiveIndex<'db, 'file>,
    ) -> ActiveIndex<'db, 'file> {
        let addr = file.as_node().addr();
        let mut tables = self.source_files.tables.lock().unwrap();
        if let Some(existing) = tables.get(&addr).and_then(|cached| cached.for_file(file)) {
            return existing;
        }
        // The file identity is stable for the graph borrow. Bound the cache across edits.
        if tables.len() >= 128 {
            tables.clear();
        }
        tables.insert(addr, CachedIndex { data: Arc::clone(&table.data) });
        table
    }

    /// Go `encoder.EncodeSourceFile` + `SetSourceFileID`.
    fn encode_source_file(&self, file: &SourceFile<'db>) -> ApiResult<Vec<u8>> {
        let (mut data, table) = encoder::encode_source_with(file, SessionIndex::new(file))
            .map_err(|e| source_file_encode_error(&e))?;
        self.store_table(file, ActiveIndex::new(file, table));
        // Go `SetSourceFileID(data, sourceFileNodeID(file))` after encoding.
        codec::set_source_file_id(&mut data, source_file_node_id(file));
        Ok(data)
    }

    fn binary_or_base64(&self, data: Vec<u8>) -> ApiResult<Response> {
        if self.binary_responses() {
            Ok(Response::Binary(data))
        } else {
            json_response(&Obj::new().set("data", s(base64_encode(&data))).build())
        }
    }

    /// Go `encodeSourceFileResponse`.
    fn encode_source_file_response(&self, file: Option<&SourceFile<'db>>) -> ApiResult<Response> {
        match file {
            None if self.binary_responses() => Ok(Response::Binary(Vec::new())),
            None => Ok(Response::null()),
            Some(f) => {
                let data = self.encode_source_file(f)?;
                self.binary_or_base64(data)
            }
        }
    }

    /// Go `nodeHandleFrom`.
    pub fn node_handle_from(&self, node: P<'db, Node<'db>>) -> ApiResult<String> {
        let file = tsrs_ast::get_source_file_of_node(node)
            .ok_or_else(|| ApiError::internal("node has no source file"))?;
        let table = self.node_index_table(&file);
        Ok(format!(
            "{}.{}.#{}.{}",
            table.get_index(node),
            node.kind() as u32,
            source_file_node_id(&file),
            &*file.path().0
        ))
    }

    /// Go `snapshotData.resolveNodeHandle`.
    pub fn resolve_node_handle<'program>(
        &self,
        program: &'program Program<'db>,
        handle: &str,
    ) -> ApiResult<ResolvedNode<'db, 'program>> {
        let parsed = codec::parse_node_handle(handle).map_err(|e| match e {
            codec::NodeHandleError::Invalid => {
                ApiError::client(format!("invalid node handle {}", go_quote(handle)))
            }
            codec::NodeHandleError::Index(err) => {
                ApiError::client(format!("invalid node handle {}: {err}", go_quote(handle)))
            }
        })?;
        let stale = || {
            ApiError::client(format!(
                "node handle {} could not be resolved (file may not be loaded or handle may be stale)",
                go_quote(handle)
            ))
        };
        let (source, file) =
            program_file(program, NodeId(parsed.source_file_id)).ok_or_else(stale)?;
        let active = self.node_index_table(file);
        active.node(parsed.index).map_err(|_| stale())?;
        Ok(ResolvedNode { source, active, index: parsed.index })
    }

    /// Go `encoder.EncodeNode(node, nil)`.
    pub(crate) fn encode_node(
        db: tsrs_compiler::ProgramDb<'db>,
        node: P<'db, Node<'db>>,
    ) -> ApiResult<Vec<u8>> {
        encoder::encode_node_bytes(db, node)
            .map_err(|e| ApiError::internal(format!("failed to encode node: {e}")))
    }

    fn register_lease(&self, lease: SourceFileLease<'db>) -> ApiResult<u64> {
        let mut leases = self.source_files.leases.lock().unwrap();
        if leases.closed {
            return Err(ApiError::client("session is closed"));
        }
        // retainSourceFile transports the id as a JSON number. Never round or
        // reuse an id, even if a client holds a stale descriptor indefinitely.
        let id = self.next_source_lease()?;
        leases.active.insert(id, lease);
        Ok(id)
    }

    /// Select the cache by its complete parse key. The handler checks the
    /// version ID separately, including for descriptors of an evicted parse.
    pub(crate) fn has_cached_file(&self, descriptor: &Value) -> bool {
        parse_cache_key(descriptor)
            .ok()
            .and_then(|key| self.snapshot_host.acquire_existing_source_file(key))
            .is_some()
    }

    /// Go `acquireCachedSourceFile`.
    pub(crate) fn acquire_cached_source_file(
        &self,
        descriptor: &Value,
    ) -> ApiResult<SourceFileLease<'db>> {
        // Field types are part of decoding the request (Go json): mismatches are invalid requests, not client
        // errors about the descriptor's contents.
        if let Value::Object(o) = descriptor {
            if let Some(result) = (["fileName", "path", "contentHash", "parseOptionsKey", "nodeId"])
                .into_iter()
                .find_map(|key| {
                    if matches!(o.get(key), None | Some(Value::Null | Value::String(_))) {
                        None
                    } else {
                        Some(Err(ApiError::invalid_request(format!(
                            "cannot unmarshal into Go string within \"/file/{key}\""
                        ))))
                    }
                })
            {
                return result;
            }
            if !matches!(o.get("scriptKind"), None | Some(Value::Null | Value::Number(_))) {
                return Err(ApiError::invalid_request(
                    "cannot unmarshal into Go core.ScriptKind within \"/file/scriptKind\"",
                ));
            }
        } else if !matches!(descriptor, Value::Null) {
            return Err(ApiError::invalid_request(
                "cannot unmarshal into Go api.SourceFileDescriptor within \"/file\"",
            ));
        }
        let key = parse_cache_key(descriptor)
            .map_err(|e| ApiError::client(format!("invalid source file descriptor: {e}")))?;
        let lease = self
            .snapshot_host
            .acquire_existing_source_file(key)
            .ok_or_else(|| ApiError::client("source file is not available"))?;
        if leased_source_file_descriptor(lease.source_file()) != descriptor_normalized(descriptor) {
            return Err(ApiError::client(
                "source file descriptor no longer identifies the cached source file",
            ));
        }
        Ok(lease)
    }

    fn create_source_file_lease(
        &self,
        file_name: &str,
        text: &str,
        options: &Value,
    ) -> ApiResult<SourceFileLease<'db>> {
        let sk = match Params(options).get("scriptKind") {
            Value::Null => ScriptKind::Unknown,
            Value::Number(n) if n.fract() == 0.0 && *n >= 0.0 => {
                script_kind_from(*n as u64).unwrap_or(ScriptKind::Unknown)
            }
            _ => return Err(ApiError::invalid_request("scriptKind must be a number")),
        };
        let raw_kind = match Params(options).get("scriptKind") {
            Value::Number(n) => *n as i64,
            _ => 0,
        };
        let sk = if raw_kind == 0 {
            tsrs_core::ensure_script_kind_from_file_name(file_name)
        } else {
            sk
        };
        if !is_valid_create_script_kind(sk)
            || (raw_kind != 0 && script_kind_from(raw_kind as u64).is_none())
        {
            return Err(ApiError::client(format!(
                "invalid scriptKind {}",
                if raw_kind != 0 { raw_kind } else { sk as i64 }
            )));
        }
        let file_name = tspath::get_normalized_absolute_path(file_name, self.current_directory());
        let options = SourceFileParseOptions {
            path: self.to_path(&file_name),
            file_name,
            ..Default::default()
        };
        Ok(self.snapshot_host.acquire_source_file(options, text, sk))
    }

    // session.go:2074
    fn resolve_create_source_file_name(&self, file_name: &str) -> ApiResult<String> {
        if file_name.is_empty() {
            return Err(ApiError::client("fileName must not be empty"));
        }
        Ok(tspath::get_normalized_absolute_path(file_name, self.current_directory()))
    }

    /// Go `encodeLeasedSourceFile`.
    fn encode_leased(&self, lease: SourceFileLease<'db>) -> ApiResult<Response> {
        let mut data = lease.source_file().encode().map_err(|e| source_file_encode_error(&e))?;
        let id = self.register_lease(lease)?;
        codec::set_source_file_lease(&mut data, id);
        self.binary_or_base64(data)
    }

    pub(crate) fn handle_create_source_file(&self, p: Params) -> ApiResult<Response> {
        let file_name = self.resolve_create_source_file_name(p.str("fileName")?)?;
        let lease =
            self.create_source_file_lease(&file_name, p.str("sourceText")?, p.get("options"))?;
        self.encode_leased(lease)
    }

    pub(crate) fn handle_create_source_file_from_file(&self, p: Params) -> ApiResult<Response> {
        let file_name = self.resolve_create_source_file_name(p.str("fileName")?)?;
        let text = self
            .base_fs()
            .read_file(&file_name)
            .ok_or_else(|| ApiError::client(format!("could not read file {file_name:?}")))?;
        let lease = self.create_source_file_lease(&file_name, &text, p.get("options"))?;
        self.encode_leased(lease)
    }

    pub(crate) fn handle_retain_source_file(&self, p: Params) -> ApiResult<Response> {
        let lease = self.acquire_cached_source_file(p.get("file"))?;
        let id = self.register_lease(lease)?;
        json_response(&Obj::new().set("lease", Value::Number(id as f64)).build())
    }

    pub(crate) fn handle_get_cached_source_file(&self, p: Params) -> ApiResult<Response> {
        let lease = self.acquire_cached_source_file(p.get("file"))?;
        let data = lease.source_file().encode().map_err(|e| source_file_encode_error(&e))?;
        self.binary_or_base64(data)
    }

    /// Go `handleGetSymbolOfDeclaration`: the binder symbol of any node, or null when it has none.
    pub(crate) fn handle_get_symbol_of_declaration(&self, p: Params) -> ApiResult<Response> {
        let index = u32::try_from(p.u64("index")?)
            .map_err(|_| ApiError::invalid_request("index must be a uint32"))?;
        let lease = self.acquire_cached_source_file(p.get("file"))?;
        let node = lease.source_file().node(index).map_err(|error| match error {
            NodeIndexError::OutOfRange => {
                ApiError::client(format!("declaration node index {index} is out of range"))
            }
            NodeIndexError::NotNode => {
                ApiError::client(format!("node index {index} is not a node"))
            }
        })?;
        let result = node
            .symbol()
            .map_or(Ok(Value::Null), crate::checker::leased_file_symbol_response)
            .map_err(crate::checker::to_api_error)?;
        json_response(&result)
    }

    pub(crate) fn handle_release_source_file(&self, p: Params) -> ApiResult<Response> {
        let id = p.u64("lease")?;
        if id == 0 {
            return Err(ApiError::client("empty source file lease"));
        }
        let lease = self
            .source_files
            .leases
            .lock()
            .unwrap()
            .active
            .remove(&id)
            .ok_or_else(|| ApiError::client(format!("source file lease {id} not found")))?;
        lease.release();
        json_response(&Value::Bool(true))
    }

    pub(crate) fn handle_get_source_file(&self, p: Params) -> ApiResult<Response> {
        let sd = self.snapshot_data(p.u64("snapshot")?)?;
        let program = sd.get_program(tsrs_project::Handle(p.u64("project")?))?;
        let file = p.document("file")?;
        let r = self.encode_source_file_response(
            program.get_source_file(&file.to_file_name(program.get_current_directory())).as_deref(),
        );
        drop(sd);
        r
    }

    pub(crate) fn handle_get_config_source_file(&self, p: Params) -> ApiResult<Response> {
        let sd = self.snapshot_data(p.u64("snapshot")?)?;
        let program = sd.get_program(tsrs_project::Handle(p.u64("project")?))?;
        let file = p.document("file")?;
        let command_line = program.command_line();
        let Some(config) = command_line.config_file else {
            return self.encode_source_file_response(None);
        };
        let cs = self.use_case_sensitive_file_names();
        let cwd = program.get_current_directory();
        let requested = tspath::to_path(&file.to_file_name(cwd), cwd, cs);
        if *config.source_file.path() == requested {
            return self.encode_source_file_response(Some(&config.source_file));
        }
        if let Some(name) = command_line
            .extended_source_files()
            .into_iter()
            .find(|name| tspath::to_path(name, cwd, cs) == requested)
        {
            let Some(text) = sd.snapshot.read_file(&name) else {
                return self.encode_source_file_response(None);
            };
            // A fresh config source file is private to this response. It will never be
            // queried through the session index, so encode it without caching a table.
            let config = tsrs_tsoptions::ConfigStorage::new();
            let parsed = tsrs_tsoptions::new_tsconfig_source_file_from_file_path(
                &config, &name, requested, &text,
            );
            let file = &parsed.source_file;
            let mut bytes =
                encoder::encode_source_bytes(file).map_err(|e| source_file_encode_error(&e))?;
            codec::set_source_file_id(&mut bytes, source_file_node_id(file));
            return self.binary_or_base64(bytes);
        }
        self.encode_source_file_response(None)
    }
}

/// Descriptors compare structurally with Go's struct equality; normalize field order/shape for comparison.
fn descriptor_normalized(v: &Value) -> Value {
    let p = Params(v);
    Obj::new()
        .set("fileName", p.get("fileName").clone())
        .set("path", p.get("path").clone())
        .set("contentHash", p.get("contentHash").clone())
        .set("parseOptionsKey", p.get("parseOptionsKey").clone())
        .set("scriptKind", p.get("scriptKind").clone())
        .set("nodeId", p.get("nodeId").clone())
        .build()
}

/// Go `%q`, which the Go session uses for node handles in its errors.
fn go_quote(s: &str) -> String {
    tsrs_core::gocompat::quote(s.as_bytes(), tsrs_core::gocompat::QuoteStyle::Go)
}
