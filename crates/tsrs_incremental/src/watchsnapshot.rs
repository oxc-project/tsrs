//! The part of an incremental program that survives replacement of its
//! syntax and checker storage. Only paths and owned data cross that boundary.
//! In particular a cached empty result differs from a missing result.

use std::sync::Arc;
use tsrs_ast::Diagnostic;
use tsrs_core::collections::SyncMap;
use tsrs_core::tspath::Path;
use tsrs_core::{CompilerOptions, P, Tristate};

use crate::program::Program;
use crate::referencemap::ReferenceMap;
use crate::snapshot::{
    BuildInfoDiagnosticWithFileName as Stored, DiagnosticsCache,
    DiagnosticsOrBuildInfoDiagnosticsWithFileName as Cached, EmitSignature, FileEmitKind, FileInfo,
    Snapshot,
};

type Diagnostics = Vec<(Path, Vec<Stored>)>;

/// Incremental history that can outlive all the source files in a watch cycle.
pub struct WatchSnapshot {
    options: CompilerOptions,
    files: SyncMap<Path, FileInfo>,
    order: Vec<Path>,
    references: ReferenceMap,
    changed: Vec<Path>,
    pending: SyncMap<Path, FileEmitKind>,
    signatures: SyncMap<Path, EmitSignature>,
    latest_changed_dts_file: String,
    semantic: Diagnostics,
    emit: Diagnostics,
    has_errors: Tristate,
    has_semantic_errors: bool,
    check_pending: bool,
    build_info_emit_pending: bool,
    package_jsons: Option<Vec<String>>,
    missing_package_jsons: Option<Vec<String>>,
    canonical_check_signature: Option<String>,
    hash_with_text: bool,
}

impl Program<'_> {
    /// Capture a completed cycle after its signature job has stopped.
    pub fn watch_snapshot(&self) -> WatchSnapshot {
        let s = &self.snapshot;
        WatchSnapshot {
            options: (*s.options()).clone(),
            files: s.file_infos.clone_map(),
            order: s.file_order.clone(),
            references: s.referenced_map.clone_references(),
            changed: s.changed_files_set.to_slice(),
            pending: s.affected_files_pending_emit.clone_map(),
            signatures: s.emit_signatures.clone_map(),
            latest_changed_dts_file: s.latest_changed_dts_file.borrow().clone(),
            semantic: save_diagnostics(&s.semantic_diagnostics_per_file),
            emit: save_diagnostics(&s.emit_diagnostics_per_file),
            has_errors: s.has_errors.get(),
            has_semantic_errors: s.has_semantic_errors.get(),
            check_pending: s.check_pending.get(),
            build_info_emit_pending: s.build_info_emit_pending.get(),
            package_jsons: s.package_jsons.borrow().clone(),
            missing_package_jsons: s.missing_package_jsons.borrow().clone(),
            canonical_check_signature: s.canonical_check_signature.get().cloned(),
            hash_with_text: s.hash_with_text,
        }
    }
}

impl WatchSnapshot {
    /// Provide incremental history to a new program. It resolves cached
    /// diagnostics against its own source files, as for build info.
    pub fn restore(self, db: tsrs_ast::Db<'_>) -> Arc<Program<'_>> {
        let s = Snapshot {
            file_infos: self.files,
            file_order: self.order,
            referenced_map: self.references,
            affected_files_pending_emit: self.pending,
            emit_signatures: self.signatures,
            hash_with_text: self.hash_with_text,
            ..Snapshot::default()
        };
        s.options.set(Some(P::new_owned(db, self.options)));
        for path in self.changed {
            s.changed_files_set.add(path);
        }
        *s.latest_changed_dts_file.borrow_mut() = self.latest_changed_dts_file;
        for (entries, target) in [
            (self.semantic, &s.semantic_diagnostics_per_file),
            (self.emit, &s.emit_diagnostics_per_file),
        ] {
            for (path, build_info_diagnostics) in entries {
                target
                    .store(path, Arc::new(Cached { build_info_diagnostics, ..Cached::default() }));
            }
        }
        s.has_errors.set(self.has_errors);
        s.has_semantic_errors.set(self.has_semantic_errors);
        s.check_pending.set(self.check_pending);
        s.build_info_emit_pending.set(self.build_info_emit_pending);
        *s.package_jsons.borrow_mut() = self.package_jsons;
        *s.missing_package_jsons.borrow_mut() = self.missing_package_jsons;
        if let Some(signature) = self.canonical_check_signature {
            let _ = s.canonical_check_signature.set(signature);
        }
        Program::new_from_snapshot(Arc::new(s))
    }
}

fn save_diagnostics(cache: &SyncMap<Path, DiagnosticsCache<'_>>) -> Diagnostics {
    let mut files = Vec::with_capacity(cache.size());
    cache.range(|path, cached| {
        let saved = match cached.diagnostics() {
            Some(items) => items.into_iter().map(|d| save_diagnostic(path, d)).collect(),
            None => cached.build_info_diagnostics.clone(),
        };
        files.push((path.clone(), saved));
        true
    });
    files
}

// Match the live build-info serializer. A missing file field means
// the file that owns this cache entry, unless no_file is set. A
// related diagnostic in another file needs its own path.
fn save_diagnostic<'db>(path: &Path, d: P<'db, Diagnostic<'db>>) -> Stored {
    let file = d.file();
    Stored {
        file: file.filter(|f| f.path() != path).map_or_default(|f| f.path().clone()),
        no_file: file.is_none(),
        pos: d.pos().unwrap_or(0),
        end: d.end().unwrap_or(0),
        code: d.code(),
        category: d.category(),
        source: d.source().to_string(),
        message_text: d.message_text().to_string(),
        message_key: d.message_key().0.to_string(),
        message_args: d.serialized_message_args(),
        message_chain: d.message_chain().iter().map(|&d| save_diagnostic(path, d)).collect(),
        related_information: d
            .related_information()
            .iter()
            .map(|&d| save_diagnostic(path, d))
            .collect(),
        reports_unnecessary: d.reports_unnecessary(),
        reports_deprecated: d.reports_deprecated(),
        skipped_on_no_emit: d.skipped_on_no_emit(),
        repopulate_info: d.repopulate_info().as_deref().cloned(),
    }
}
