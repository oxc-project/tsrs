// Port of execute/incremental/snapshot.go.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, OnceLock};
use tsrs_core::FrozenCell;

use tsrs_ast::{
    self as ast, Diagnostic, DiagnosticExt, RepopulateDiagnosticInfo, RepopulateDiagnosticKind,
    SourceFile,
};
use tsrs_compiler::Program as CompilerProgram;
use tsrs_core::collections::{SyncMap, SyncSet};
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{CompilerOptions, P, ResolutionMode, Tristate, new_text_range};
use tsrs_diagnostics::{Category, Key};

use crate::emit::WriteFileData;
use crate::referencemap::ReferenceMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileInfo {
    pub version: String,
    pub signature: String,
    pub affects_global_scope: bool,
    pub implied_node_format: ResolutionMode,
    // tsrs-only: whether this version of the file declares an interface. Recorded under canonical diagnostics
    // (build info `tsrsInterfaceFiles`); `None` when unknown.
    pub declares_interface: Option<bool>,
}

impl FileInfo {
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn signature(&self) -> &str {
        &self.signature
    }
    pub fn affects_global_scope(&self) -> bool {
        self.affects_global_scope
    }
    pub fn implied_node_format(&self) -> ResolutionMode {
        self.implied_node_format
    }
}

// snapshot.go:32
pub fn compute_hash(text: &str, hash_with_text: bool) -> String {
    // xxh3.Uint128.Bytes() is big-endian Hi then Lo.
    let hash_bytes = xxhash_rust::xxh3::xxh3_128(text.as_bytes()).to_be_bytes();
    let mut hash = String::with_capacity(32);
    for b in hash_bytes {
        let _ = write!(hash, "{b:02x}");
    }
    if hash_with_text {
        hash += "-";
        hash += text;
    }
    hash
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct FileEmitKind: u32 {
        const None        = 0;
        const Js          = 1 << 0; // emit js file
        const JsMap       = 1 << 1; // emit js.map file
        const JsInlineMap = 1 << 2; // emit inline source map in js file
        const DtsErrors   = 1 << 3; // emit dts errors
        const DtsEmit     = 1 << 4; // emit d.ts file
        const DtsMap      = 1 << 5; // emit d.ts.map file

        const Dts        = Self::DtsErrors.bits() | Self::DtsEmit.bits();
        const AllJs      = Self::Js.bits() | Self::JsMap.bits() | Self::JsInlineMap.bits();
        const AllDtsEmit = Self::DtsEmit.bits() | Self::DtsMap.bits();
        const AllDts     = Self::Dts.bits() | Self::DtsMap.bits();
        const All        = Self::AllJs.bits() | Self::AllDts.bits();
    }
}

// snapshot.go:62
pub fn get_file_emit_kind(options: &CompilerOptions) -> FileEmitKind {
    let mut result = FileEmitKind::Js;
    if options.source_map.is_true() {
        result |= FileEmitKind::JsMap;
    }
    if options.inline_source_map.is_true() {
        result |= FileEmitKind::JsInlineMap;
    }
    if options.get_emit_declarations() {
        result |= FileEmitKind::Dts;
    }
    if options.declaration_map.is_true() {
        result |= FileEmitKind::DtsMap;
    }
    if options.emit_declaration_only.is_true() {
        result &= FileEmitKind::AllDts;
    }
    result
}

// snapshot.go:82
pub(crate) fn get_pending_emit_kind_with_options(
    options: &CompilerOptions,
    old_options: &CompilerOptions,
) -> FileEmitKind {
    let old_emit_kind = get_file_emit_kind(old_options);
    let new_emit_kind = get_file_emit_kind(options);
    get_pending_emit_kind(new_emit_kind, old_emit_kind)
}

// snapshot.go:88
pub(crate) fn get_pending_emit_kind(
    emit_kind: FileEmitKind,
    old_emit_kind: FileEmitKind,
) -> FileEmitKind {
    if old_emit_kind == emit_kind {
        return FileEmitKind::None;
    }
    if old_emit_kind.is_empty() || emit_kind.is_empty() {
        return emit_kind;
    }
    let diff = old_emit_kind ^ emit_kind;
    let mut result = FileEmitKind::None;
    // If there is diff in Js emit, pending emit is js emit flags
    if diff.intersects(FileEmitKind::AllJs) {
        result |= emit_kind & FileEmitKind::AllJs;
    }
    // If dts errors pending, add dts errors flag
    if diff.intersects(FileEmitKind::DtsErrors) {
        result |= emit_kind & FileEmitKind::AllDts;
    }
    // If there is diff in Dts emit, pending emit is dts emit flags
    if diff.intersects(FileEmitKind::AllDtsEmit) {
        result |= emit_kind & FileEmitKind::AllDtsEmit;
    }
    result
}

// Signature (Hash of d.ts emitted), is string if it was emitted using same d.ts.map option as what compilerOptions indicate,
// otherwise tuple of string
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmitSignature {
    pub(crate) signature: String,
    pub(crate) signature_with_different_options: Option<Vec<String>>,
}

impl EmitSignature {
    // Covert to Emit signature based on oldOptions and EmitSignature format
    // If d.ts map options differ then swap the format, otherwise use as is
    pub(crate) fn get_new_emit_signature(
        &self,
        old_options: &CompilerOptions,
        new_options: &CompilerOptions,
    ) -> EmitSignature {
        if old_options.declaration_map.is_true() == new_options.declaration_map.is_true() {
            return self.clone();
        }
        match &self.signature_with_different_options {
            None => EmitSignature {
                signature: String::new(),
                signature_with_different_options: Some(vec![self.signature.clone()]),
            },
            Some(with_different_options) => EmitSignature {
                signature: with_different_options[0].clone(),
                signature_with_different_options: None,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct BuildInfoDiagnosticWithFileName {
    // filename if it is for a File thats other than its stored for
    pub(crate) file: Path,
    pub(crate) no_file: bool,
    pub(crate) pos: u32,
    pub(crate) end: u32,
    pub(crate) code: i32,
    pub(crate) category: Category,
    pub(crate) source: String,
    pub(crate) message_text: String,
    pub(crate) message_key: String,
    pub(crate) message_args: Vec<String>,
    pub(crate) message_chain: Vec<BuildInfoDiagnosticWithFileName>,
    pub(crate) related_information: Vec<BuildInfoDiagnosticWithFileName>,
    pub(crate) reports_unnecessary: bool,
    pub(crate) reports_deprecated: bool,
    pub(crate) skipped_on_no_emit: bool,
    pub(crate) repopulate_info: Option<RepopulateDiagnosticInfo>,
}

impl Default for BuildInfoDiagnosticWithFileName {
    fn default() -> Self {
        BuildInfoDiagnosticWithFileName {
            file: Path::default(),
            no_file: false,
            pos: 0,
            end: 0,
            code: 0,
            category: Category::Warning,
            source: String::new(),
            message_text: String::new(),
            message_key: String::new(),
            message_args: Vec::new(),
            message_chain: Vec::new(),
            related_information: Vec::new(),
            reports_unnecessary: false,
            reports_deprecated: false,
            skipped_on_no_emit: false,
            repopulate_info: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct DiagnosticsOrBuildInfoDiagnosticsWithFileName<'db> {
    pub(crate) diagnostics: Mutex<Option<Vec<P<'db, Diagnostic<'db>>>>>,
    pub(crate) build_info_diagnostics: Vec<BuildInfoDiagnosticWithFileName>,
}

impl<'db> DiagnosticsOrBuildInfoDiagnosticsWithFileName<'db> {
    pub(crate) fn from_diagnostics(
        diagnostics: Vec<P<'db, Diagnostic<'db>>>,
    ) -> Arc<DiagnosticsOrBuildInfoDiagnosticsWithFileName<'db>> {
        Arc::new(DiagnosticsOrBuildInfoDiagnosticsWithFileName {
            diagnostics: Mutex::new(Some(diagnostics)),
            build_info_diagnostics: Vec::new(),
        })
    }

    pub(crate) fn has_diagnostics(&self) -> bool {
        self.diagnostics.lock().unwrap().as_ref().is_some_and(|d| !d.is_empty())
    }

    pub(crate) fn diagnostics(&self) -> Option<Vec<P<'db, Diagnostic<'db>>>> {
        self.diagnostics.lock().unwrap().clone()
    }
}

impl BuildInfoDiagnosticWithFileName {
    // snapshot.go:150
    fn to_diagnostic<'db>(
        &self,
        db: tsrs_ast::Db<'db>,
        p: &CompilerProgram<'db>,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> P<'db, Diagnostic<'db>> {
        let file_for_diagnostic = if !self.file.is_empty() {
            p.get_source_file_by_path(&self.file)
        } else if !self.no_file {
            file
        } else {
            None
        };

        if self.repopulate_info.is_some() {
            return repopulate_diagnostic_chain(db, self, p, file_for_diagnostic);
        }

        let message_chain: Vec<P<'db, Diagnostic<'db>>> = self
            .message_chain
            .iter()
            .map(|msg| msg.to_diagnostic(db, p, file_for_diagnostic))
            .collect();
        let related_information: Vec<P<'db, Diagnostic<'db>>> = self
            .related_information
            .iter()
            .map(|info| info.to_diagnostic(db, p, file_for_diagnostic))
            .collect();
        ast::new_diagnostic_from_serialized(
            db,
            file_for_diagnostic,
            new_text_range(self.pos, self.end),
            self.code,
            self.category,
            ast::SerializedMessage {
                key: Key(&self.message_key),
                source: &self.source,
                message_text: &self.message_text,
            },
            self.message_args.clone(),
            &message_chain,
            &related_information,
            self.reports_unnecessary,
            self.reports_deprecated,
            self.skipped_on_no_emit,
        )
    }

    // snapshot.go:203
    fn to_diagnostic_without_repopulate<'db>(
        &self,
        db: tsrs_ast::Db<'db>,
        p: &CompilerProgram<'db>,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> P<'db, Diagnostic<'db>> {
        let message_chain: Vec<P<'db, Diagnostic<'db>>> =
            self.message_chain.iter().map(|msg| msg.to_diagnostic(db, p, file)).collect();
        let related_information: Vec<P<'db, Diagnostic<'db>>> =
            self.related_information.iter().map(|info| info.to_diagnostic(db, p, file)).collect();
        ast::new_diagnostic_from_serialized(
            db,
            file,
            new_text_range(self.pos, self.end),
            self.code,
            self.category,
            Key(&self.message_key),
            self.message_args.clone(),
            &message_chain,
            &related_information,
            self.reports_unnecessary,
            self.reports_deprecated,
            self.skipped_on_no_emit,
        )
    }
}

// repopulateDiagnosticChain recomputes a diagnostic chain entry that depends on
// program state which may have changed between incremental builds.
// snapshot.go:189
pub(crate) fn repopulate_diagnostic_chain<'db>(
    db: tsrs_ast::Db<'db>,
    b: &BuildInfoDiagnosticWithFileName,
    p: &CompilerProgram<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
) -> P<'db, Diagnostic<'db>> {
    let info = b.repopulate_info.as_ref().unwrap();
    match info.kind {
        RepopulateDiagnosticKind::ModeMismatch => repopulate_mode_mismatch_chain(db, b, p, file),
        RepopulateDiagnosticKind::ModuleNotFound => {
            repopulate_module_not_found_chain(db, b, p, file, info)
        }
    }
}

// snapshot.go:225
fn repopulate_mode_mismatch_chain<'db>(
    db: tsrs_ast::Db<'db>,
    b: &BuildInfoDiagnosticWithFileName,
    p: &CompilerProgram<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
) -> P<'db, Diagnostic<'db>> {
    let Some(file) = file else {
        return b.to_diagnostic_without_repopulate(db, p, file);
    };

    let details = tsrs_checker::create_mode_mismatch_details(p, file);

    let next_chain: Vec<P<'db, Diagnostic<'db>>> =
        b.message_chain.iter().map(|msg| msg.to_diagnostic(db, p, Some(file))).collect();

    ast::new_diagnostic_from_serialized(
        db,
        Some(file),
        new_text_range(b.pos, b.end),
        details.message.code(),
        details.message.category(),
        details.message.key(),
        details.args,
        &next_chain,
        &[],
        false,
        false,
        false,
    )
}

// snapshot.go:252
fn repopulate_module_not_found_chain<'db>(
    db: tsrs_ast::Db<'db>,
    b: &BuildInfoDiagnosticWithFileName,
    p: &CompilerProgram<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
    info: &RepopulateDiagnosticInfo,
) -> P<'db, Diagnostic<'db>> {
    let Some(file) = file else {
        return b.to_diagnostic_without_repopulate(db, p, file);
    };

    let mut package_name = info.package_name.as_str();
    if package_name.is_empty() {
        package_name = &info.module_reference;
    }

    let details = tsrs_checker::create_module_not_found_chain(
        p,
        file,
        &info.module_reference,
        info.mode,
        package_name,
    );

    let next_chain: Vec<P<'db, Diagnostic<'db>>> =
        b.message_chain.iter().map(|msg| msg.to_diagnostic(db, p, Some(file))).collect();

    ast::new_diagnostic_from_serialized(
        db,
        Some(file),
        new_text_range(b.pos, b.end),
        details.message.code(),
        details.message.category(),
        details.message.key(),
        details.args,
        &next_chain,
        &[],
        false,
        false,
        false,
    )
}

impl<'db> DiagnosticsOrBuildInfoDiagnosticsWithFileName<'db> {
    // snapshot.go:285
    pub(crate) fn get_diagnostics(
        &self,
        db: tsrs_ast::Db<'db>,
        p: &CompilerProgram<'db>,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> Vec<P<'db, Diagnostic<'db>>> {
        if let Some(diagnostics) = self.diagnostics.lock().unwrap().as_ref() {
            return diagnostics.clone();
        }
        // Convert and cache the diagnostics
        let diagnostics: Vec<P<'db, Diagnostic<'db>>> = self
            .build_info_diagnostics
            .iter()
            .map(|diag| diag.to_diagnostic(db, p, file))
            .collect();
        *self.diagnostics.lock().unwrap() = Some(diagnostics.clone());
        diagnostics
    }
}

/// Small mutable fields shared between the incremental worker and its owner.
/// No guard is held during a nested emit or a callback.
#[derive(Default)]
pub struct SnapshotValue<T>(Mutex<T>);

impl<T: Copy> SnapshotValue<T> {
    pub fn get(&self) -> T {
        *self.0.lock().unwrap()
    }

    pub fn set(&self, value: T) {
        *self.0.lock().unwrap() = value;
    }
}

pub type DiagnosticsCache<'db> = Arc<DiagnosticsOrBuildInfoDiagnosticsWithFileName<'db>>;

#[derive(Default)]
pub struct Snapshot<'db> {
    // These are the fields that get serialized

    // Information of the file eg. its version, signature etc
    pub file_infos: SyncMap<Path, FileInfo>,
    pub(crate) options: SnapshotValue<Option<P<'db, CompilerOptions>>>,
    //  Contains the map of ReferencedSet=Referenced files of the file if module emit is enabled
    pub referenced_map: ReferenceMap,
    // Cache of semantic diagnostics for files with their Path being the key
    pub semantic_diagnostics_per_file: SyncMap<Path, DiagnosticsCache<'db>>,
    // Cache of dts emit diagnostics for files with their Path being the key
    pub emit_diagnostics_per_file: SyncMap<Path, DiagnosticsCache<'db>>,
    // The map has key by source file's path that has been changed
    pub changed_files_set: SyncSet<Path>,
    // Files pending to be emitted
    pub affected_files_pending_emit: SyncMap<Path, FileEmitKind>,
    // Name of the file whose dts was the latest to change
    pub(crate) latest_changed_dts_file: FrozenCell<String>,
    // Hash of d.ts emitted for the file, use to track when emit of d.ts changes
    pub(crate) emit_signatures: SyncMap<Path, EmitSignature>,
    // Recorded if program had errors that need to be reported even with --noCheck
    pub(crate) has_errors: SnapshotValue<Tristate>,
    // Recorded if program had semantic errors only for non incremental build
    pub(crate) has_semantic_errors: SnapshotValue<bool>,
    // If semantic diagnostic check is pending
    pub(crate) check_pending: SnapshotValue<bool>,
    // Looked up package.json files from
    pub(crate) package_jsons: FrozenCell<Option<Vec<String>>>,
    pub(crate) missing_package_jsons: FrozenCell<Option<Vec<String>>>,
    // tsrs-only, versioned proof of canonical report placement; absent in Go-compatible history.
    pub canonical_check_signature: OnceLock<String>,

    // Additional fields that are not serialized but needed to track state

    // Reconstructed from build-info fileNames when loading incremental state. tsrs also uses the program order for
    // history-dependent diagnostics.
    pub file_order: Vec<Path>,
    // true if build info emit is pending
    pub build_info_emit_pending: SnapshotValue<bool>,
    pub(crate) has_errors_from_old_state: SnapshotValue<Tristate>,
    pub(crate) has_semantic_errors_from_old_state: SnapshotValue<bool>,
    pub(crate) package_jsons_from_old_state: FrozenCell<Option<Vec<String>>>,
    pub(crate) missing_package_jsons_from_old_state: FrozenCell<Option<Vec<String>>>,
    //  Cache of all files excluding default library file for the current program
    pub(crate) all_files_excluding_default_library_file: OnceLock<Vec<P<'db, SourceFile<'db>>>>,
    pub(crate) has_changed_dts_file: SnapshotValue<bool>,
    pub(crate) has_emit_diagnostics: SnapshotValue<bool>,

    // Used with testing to add text of hash for better comparison
    pub(crate) hash_with_text: bool,
    // Own the diagnostics copied from preceding versions until the final reader leaves.
    pub(crate) diagnostic_region: OnceLock<tsrs_core::arena::Region>,
}

impl<'db> Snapshot<'db> {
    /// Replace shared cache entries only in the new snapshot. Mutating a shared
    /// vector in place would leave the previous snapshot pointing into this one.
    pub(crate) fn copy_diagnostics(&self, region: tsrs_core::arena::Region) {
        let region = self.diagnostic_region.get_or_init(|| region);
        let _scope = region.enter();
        for map in [&self.semantic_diagnostics_per_file, &self.emit_diagnostics_per_file] {
            let mut copies = Vec::new();
            map.range(|path, cache| {
                if let Some(diagnostics) = cache.diagnostics()
                    && !diagnostics.is_empty()
                {
                    let copy = DiagnosticsOrBuildInfoDiagnosticsWithFileName {
                        diagnostics: Mutex::new(Some(
                            diagnostics.iter().map(|d| d.copy_deep()).collect(),
                        )),
                        build_info_diagnostics: cache.build_info_diagnostics.clone(),
                    };
                    copies.push((path.clone(), Arc::new(copy)));
                }
                true
            });
            for (path, cache) in copies {
                map.store(path, cache);
            }
        }
    }

    pub(crate) fn options(&self) -> P<'db, CompilerOptions> {
        self.options.get().unwrap()
    }

    // snapshot.go:351
    pub(crate) fn add_file_to_change_set(&self, file_path: Path) {
        self.changed_files_set.add(file_path);
        self.build_info_emit_pending.set(true);
    }

    // snapshot.go:356
    pub(crate) fn add_file_to_affected_files_pending_emit(
        &self,
        file_path: &Path,
        emit_kind: FileEmitKind,
    ) {
        let existing_kind = self.affected_files_pending_emit.load(file_path).unwrap_or_default();
        self.affected_files_pending_emit.store(file_path.clone(), existing_kind | emit_kind);
        if emit_kind.intersects(FileEmitKind::DtsErrors) {
            self.emit_diagnostics_per_file.delete(file_path);
        }
        self.build_info_emit_pending.set(true);
    }

    // snapshot.go:365
    pub(crate) fn get_all_files_excluding_default_library_file(
        &self,
        program: &CompilerProgram<'db>,
        first_source_file: Option<P<'db, SourceFile<'db>>>,
    ) -> &[P<'db, SourceFile<'db>>] {
        self.all_files_excluding_default_library_file.get_or_init(|| {
            let files = program.get_source_files();
            let mut all_files_excluding_default_library_file = Vec::with_capacity(files.len());
            let mut add_source_file = |file: P<'db, SourceFile<'db>>| {
                if !program.is_source_file_default_library(file.path()) {
                    all_files_excluding_default_library_file.push(file);
                }
            };
            if let Some(first_source_file) = first_source_file {
                add_source_file(first_source_file);
            }
            for &file in files {
                if Some(file) != first_source_file {
                    add_source_file(file);
                }
            }
            all_files_excluding_default_library_file
        })
    }

    // snapshot.go:404
    pub(crate) fn compute_signature_with_diagnostics(
        &self,
        file: P<'db, SourceFile<'db>>,
        text: &str,
        data: &WriteFileData<'db>,
    ) -> String {
        let mut builder = String::new();
        builder.push_str(get_text_handling_source_map_for_signature(text, data));
        for &diag in &data.diagnostics {
            diagnostic_to_string_builder(Some(diag), file, &mut builder);
        }
        self.compute_hash(&builder)
    }

    // snapshot.go:450
    pub(crate) fn compute_hash(&self, text: &str) -> String {
        compute_hash(text, self.hash_with_text)
    }

    // snapshot.go:454
    pub(crate) fn can_use_incremental_state(&self) -> bool {
        let options = self.options();
        if !options.is_incremental() && options.build.is_true() {
            // If not incremental build (with tsc -b), we don't need to track state except diagnostics per file so we can use it
            return false;
        }
        true
    }
}

// snapshot.go:397
pub(crate) fn get_text_handling_source_map_for_signature<'a>(
    text: &'a str,
    data: &WriteFileData<'_>,
) -> &'a str {
    if let Some(source_map_url_pos) = data.source_map_url_pos {
        return &text[..source_map_url_pos as usize];
    }
    text
}

// snapshot.go:413
pub fn diagnostic_to_string_builder<'db>(
    diagnostic: Option<P<'db, Diagnostic<'db>>>,
    file: P<'db, SourceFile<'db>>,
    builder: &mut String,
) {
    let Some(diagnostic) = diagnostic else {
        return;
    };
    builder.push('\n');
    if diagnostic.file() != Some(file) {
        // Go dereferences diagnostic.File() here; a file-less diagnostic would panic.
        let diagnostic_file = diagnostic.file().unwrap();
        builder.push_str(&tspath::ensure_path_is_non_module_name(
            &tspath::get_relative_path_from_directory(
                &tspath::get_directory_path(file.path()),
                diagnostic_file.path(),
                &ComparePathsOptions::default(),
            ),
        ));
    }
    if diagnostic.file().is_some() {
        // Go prints the raw ints: a synthetic position is -1, and its length 0.
        let _ = write!(
            builder,
            "({},{}): ",
            diagnostic.pos().map_or(-1, i64::from),
            diagnostic.len().map_or(0, i64::from)
        );
    }
    builder.push_str(diagnostic.category().name());
    let _ = write!(builder, "{}: ", diagnostic.code());
    builder.push_str(diagnostic.message_key().0);
    builder.push('\n');
    builder.extend(diagnostic.message_args().iter().flat_map(|arg| [arg.as_str(), "\n"]));
    for &chain in diagnostic.message_chain() {
        diagnostic_to_string_builder(Some(chain), file, builder);
    }
    for &info in diagnostic.related_information() {
        diagnostic_to_string_builder(Some(info), file, builder);
    }
}
