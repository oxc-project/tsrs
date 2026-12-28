// Contract between the checker lane and the core session (Go `snapshotData`, `checkerSetup` and the
// node-handle / source-file-descriptor helpers in tsc/internal/api/session.go).
//
// The core session implements `CheckerHost`. Its scopes pin snapshots and cached files for the
// duration of one request.

use std::sync::Arc;

use tsrs_ast::{Node, SourceFile};
use tsrs_compiler::Program;
use tsrs_core::P;
use tsrs_core::context::Context;
use tsrs_core::json::Value;
use tsrs_project::{Snapshot, SourceFileLease};

use crate::sourcefiles::ResolvedNode;

use super::registry::CheckerRegistry;

/// Go `ErrInvalidRequest` (params could not be decoded) vs `ErrClientError` (well-formed request that
/// refers to something invalid: unknown project, stale handle, wrong type kind, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckerErrorKind {
    InvalidRequest,
    Client,
    /// A dependency of the handler (codec node handles, source-file leases) is not available in this
    /// build; maps to core's `ErrorKind::Unsupported`, never to a fake success.
    Unsupported,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckerError {
    pub kind: CheckerErrorKind,
    pub message: String,
}

impl CheckerError {
    pub fn client(message: impl Into<String>) -> CheckerError {
        CheckerError { kind: CheckerErrorKind::Client, message: message.into() }
    }

    pub(crate) fn unsupported(message: impl Into<String>) -> CheckerError {
        CheckerError { kind: CheckerErrorKind::Unsupported, message: message.into() }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> CheckerError {
        CheckerError { kind: CheckerErrorKind::InvalidRequest, message: message.into() }
    }
}

impl std::fmt::Display for CheckerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            CheckerErrorKind::InvalidRequest => write!(f, "api: invalid request: {}", self.message),
            CheckerErrorKind::Client => write!(f, "api: client error: {}", self.message),
            CheckerErrorKind::Unsupported => write!(f, "api: unsupported: {}", self.message),
            CheckerErrorKind::Internal => f.write_str(&self.message),
        }
    }
}

pub type CheckerResult<T> = Result<T, CheckerError>;

/// A handler result. `EncodedNode` carries the binary AST encoding of a synthesized node
/// (typeToTypeNode / signatureToSignatureDeclaration); the transport sends it as raw binary (msgpack)
/// or as `{ "data": base64 }` (JSON-RPC), exactly like Go's `RawBinary` / `SourceFileResponse`. `None` is
/// Go's nil node: an empty `RawBinary` with binary responses, else `null`.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::too_long_first_doc_paragraph,
    reason = "Public for the integration tests; the comment keeps its upstream wording."
)]
pub enum CheckerResponse {
    Json(Value),
    EncodedNode(Option<Vec<u8>>),
}

/// A retained snapshot for the duration of one request. Core must keep the snapshot referenced (and its
/// programs, checkers and source files alive) until this scope is dropped; `release` runs on drop.
pub struct SnapshotScope<'db> {
    pub handle: u64,
    pub snapshot: Arc<Snapshot<'db>>,
    /// The snapshot's checker registries (Go `symbolRegistry` + `projectRegistries`). Core stores one
    /// per API snapshot handle and calls `CheckerRegistry::release` before dropping its last reference.
    pub registry: Arc<CheckerRegistry<'db>>,
    pub release: Option<Box<dyn FnOnce() + 'db>>,
}

impl Drop for SnapshotScope<'_> {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

/// A leased cached source file (Go `acquireCachedSourceFile` + `lease.Release`).
pub struct CachedFileScope<'db>(pub(super) CachedFileOwner<'db>);

pub(super) enum CachedFileOwner<'db> {
    Leased(SourceFileLease<'db>),
    Custom { file: P<'db, SourceFile<'db>>, release: Option<Box<dyn FnOnce()>> },
}

impl<'db> CachedFileScope<'db> {
    /// For custom hosts that provide their own file, node handles and descriptor callbacks.
    /// The host keeps the file alive until the scope invokes `release` on drop.
    pub fn custom(file: P<'db, SourceFile<'db>>, release: Option<Box<dyn FnOnce()>>) -> Self {
        Self(CachedFileOwner::Custom { file, release })
    }
}

impl Drop for CachedFileScope<'_> {
    fn drop(&mut self) {
        if let CachedFileOwner::Custom { release, .. } = &mut self.0
            && let Some(release) = release.take()
        {
            release();
        }
    }
}

/// Implemented by the core session.
pub trait CheckerHost<'db> {
    /// Request context (cancellation, locale). The checker module adds `CheckerLifetime::API`.
    fn context(&self) -> Context;

    /// Go `getSnapshotData`: an unknown or released handle is a client error.
    fn snapshot(&self, handle: u64) -> CheckerResult<SnapshotScope<'db>>;

    /// Go `acquireCachedSourceFile(descriptor)` for file-owned symbol references that carry no snapshot.
    fn acquire_cached_source_file(&self, descriptor: &Value)
    -> CheckerResult<CachedFileScope<'db>>;

    /// Go `newSourceFileDescriptor(file)` as its wire object
    /// `{ fileName, path, contentHash, parseOptionsKey, scriptKind, nodeId }`.
    fn source_file_descriptor(&self, file: P<'db, SourceFile<'db>>) -> CheckerResult<Value>;

    /// `source_file_descriptor(file) == descriptor`, which a host may answer without building the descriptor.
    fn source_file_descriptor_matches(
        &self,
        file: P<'db, SourceFile<'db>>,
        descriptor: &Value,
    ) -> CheckerResult<bool> {
        Ok(self.source_file_descriptor(file)? == *descriptor)
    }

    /// Go `sourceFileNodeID(file)` (used for `CompactSymbolReference.file`).
    fn source_file_node_id(&self, file: P<'db, SourceFile<'db>>) -> CheckerResult<u64>;

    /// Go `nodeHandleFrom(node)`: `"<index>.<kind>.#<sourceFileID>.<path>"` using the encoder's node index table.
    fn node_handle(&self, node: P<'db, Node<'db>>) -> CheckerResult<String>;

    /// Go `snapshotData.resolveNodeHandle(program, handle)`: a request handle, `"<index>.#<sourceFileID>"`.
    fn resolve_node_handle<'program>(
        &self,
        program: &'program Program<'db>,
        handle: &str,
    ) -> CheckerResult<ResolvedNode<'db, 'program>>;

    /// Go `encoder.EncodeNode(node, nil)` for a synthesized node.
    fn encode_node(&self, node: P<'db, Node<'db>>) -> CheckerResult<Vec<u8>>;

    /// Go `snapshotHost.CloneSnapshotWithAutoImports(ctx, base, file.ToURI(cwd), nil)`. The returned
    /// snapshot carries one reference owned by the caller (Go `defer preparedSnapshot.Deref()`).
    fn clone_snapshot_with_auto_imports(
        &self,
        base: &Snapshot<'db>,
        file_name: &str,
    ) -> CheckerResult<Arc<Snapshot<'db>>>;

    /// Go `if s.projectSession != nil { s.projectSession.TryAdoptSnapshotInBackground(base, prepared) }`: an
    /// LSP-attached session offers the snapshot it prepared for auto-imports to the language server.
    fn try_adopt_snapshot_in_background(
        &self,
        base: &Arc<Snapshot<'db>>,
        prepared: &Arc<Snapshot<'db>>,
    );
}

/// A host might also hold another program with the same lifetime. Check
/// identity before passing a node to the native checker or language service.
pub(super) fn resolve_program_node<'db>(
    host: &dyn CheckerHost<'db>,
    program: &Program<'db>,
    handle: &str,
) -> CheckerResult<P<'db, Node<'db>>> {
    let resolved = host.resolve_node_handle(program, handle)?;
    if !resolved.belongs_to(program) {
        return Err(CheckerError::client("node handle belongs to another program"));
    }
    Ok(resolved.for_checker())
}
