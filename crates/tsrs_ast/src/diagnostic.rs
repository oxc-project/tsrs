#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::fmt;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_core::tspath::Path;
use tsrs_core::{OwnedCell, P, ResolutionMode, TextRange, alloc_slice};
use tsrs_diagnostics::{self as diagnostics, Category, Key, Message, MessageView};

use crate::SourceFile;

#[derive(Clone, Copy, Debug)]
struct DiagnosticCategory(Category);
tsrs_core::shared_scalar!(DiagnosticCategory);

// RepopulateDiagnosticKind indicates the kind of repopulation for a diagnostic chain entry.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RepopulateDiagnosticKind {
    ModeMismatch = 1,
    ModuleNotFound = 2,
}

// RepopulateDiagnosticInfo stores information needed to recompute a diagnostic chain entry
// during incremental builds when the program state may have changed.
#[derive(Clone, Debug)]
pub struct RepopulateDiagnosticInfo {
    pub kind: RepopulateDiagnosticKind,
    pub module_reference: String,
    pub mode: ResolutionMode,
    pub package_name: String,
}

// Retain a catalog entry directly. A runtime message belongs to the
// diagnostic and can be shared across snapshots.
#[derive(Clone)]
pub struct DiagnosticMessage(DirectMessage);

#[derive(Clone)]
enum DirectMessage {
    Catalog(&'static Message),
    Runtime(Arc<str>),
}

impl From<&MessageView<'_>> for DiagnosticMessage {
    fn from(message: &MessageView<'_>) -> Self {
        match message.catalog_entry() {
            Some(entry) => Self(DirectMessage::Catalog(entry)),
            None => new_ad_hoc_message(message.text()),
        }
    }
}

impl DiagnosticMessage {
    pub fn view(&self) -> MessageView<'_> {
        match &self.0 {
            DirectMessage::Catalog(message) => **message,
            DirectMessage::Runtime(text) => MessageView::ad_hoc(text),
        }
    }
}

/// Text read from build info. A diagnostic takes its own copy on creation.
#[derive(Clone, Copy, Default)]
pub struct SerializedMessage<'a> {
    pub key: Key<'a>,
    /// A custom diagnostic prefix also marks positions in the original, untransformed source.
    pub source: &'a str,
    /// Already localized by the external process.
    pub message_text: &'a str,
}

impl<'a> From<Key<'a>> for SerializedMessage<'a> {
    fn from(key: Key<'a>) -> Self {
        Self { key, ..Self::default() }
    }
}

struct ExternalMessage {
    key: Box<str>,
    source: Box<str>,
    message_text: Box<str>,
}

// A direct message already has its key. Most serialized diagnostics
// have just a key, which must survive the snapshot that supplied it.
#[derive(Clone)]
enum MessageData {
    Direct(DiagnosticMessage),
    Serialized(Arc<str>),
    External(Arc<ExternalMessage>),
}

impl MessageData {
    fn serialized(message: SerializedMessage<'_>) -> Self {
        if message.source.is_empty() && message.message_text.is_empty() {
            return Self::Serialized(Arc::from(message.key.as_str()));
        }
        Self::External(Arc::new(ExternalMessage {
            key: message.key.as_str().into(),
            source: message.source.into(),
            message_text: message.message_text.into(),
        }))
    }
}

pub struct Diagnostic<'db> {
    pub db: crate::Db<'db>,
    file: OwnedCell<Option<P<'db, SourceFile<'db>>>>,
    loc: OwnedCell<Option<TextRange>>,
    code: i32,
    category: OwnedCell<DiagnosticCategory>,
    message: MessageData,
    message_args: Vec<String>,
    // The catalog uses argument slots 0 through 4. Only cooked JS values need marking.
    js_arg_mask: OwnedCell<u8>,
    message_chain: OwnedCell<&'db [P<'db, Diagnostic<'db>>]>,
    related_information: OwnedCell<&'db [P<'db, Diagnostic<'db>>]>,
    reports_unnecessary: bool,
    reports_deprecated: bool,
    skipped_on_no_emit: OwnedCell<bool>,
    repopulate_info: OwnedCell<Option<P<'db, RepopulateDiagnosticInfo>>>,
}

impl<'db> Diagnostic<'db> {
    pub fn file(&self) -> Option<P<'db, SourceFile<'db>>> {
        self.file.get()
    }
    pub fn pos(&self) -> Option<u32> {
        self.loc.get()?.source_pos()
    }
    pub fn end(&self) -> Option<u32> {
        self.loc.get()?.source_end()
    }
    #[expect(
        clippy::len_without_is_empty,
        reason = "This accessor reports a position or optional diagnostic length, not a container size."
    )]
    pub fn len(&self) -> Option<u32> {
        self.loc.get()?.len()
    }
    pub fn loc(&self) -> Option<TextRange> {
        self.loc.get()
    }
    pub fn code(&self) -> i32 {
        self.code
    }
    pub fn category(&self) -> Category {
        self.category.get().0
    }
    pub fn source(&self) -> &str {
        match &self.message {
            MessageData::External(message) => &message.source,
            _ => "",
        }
    }
    pub fn message(&self) -> Option<MessageView<'_>> {
        match &self.message {
            MessageData::Direct(message) => Some(message.view()),
            MessageData::Serialized(_) | MessageData::External(_) => None,
        }
    }
    pub fn message_text(&self) -> &str {
        match &self.message {
            MessageData::External(message) => &message.message_text,
            _ => "",
        }
    }
    pub fn message_key(&self) -> Key<'_> {
        match &self.message {
            MessageData::Direct(message) => message.view().key(),
            MessageData::Serialized(key) => Key(key),
            MessageData::External(message) => Key(&message.key),
        }
    }
    pub fn message_args(&self) -> &[String] {
        &self.message_args
    }
    pub fn message_chain(&self) -> &[P<'db, Diagnostic<'db>>] {
        self.message_chain.get()
    }
    pub fn related_information(&self) -> &[P<'db, Diagnostic<'db>>] {
        self.related_information.get()
    }
    pub fn reports_unnecessary(&self) -> bool {
        self.reports_unnecessary
    }
    pub fn reports_deprecated(&self) -> bool {
        self.reports_deprecated
    }
    pub fn skipped_on_no_emit(&self) -> bool {
        self.skipped_on_no_emit.get()
    }
    pub fn repopulate_info(&self) -> Option<P<'db, RepopulateDiagnosticInfo>> {
        self.repopulate_info.get()
    }

    pub fn set_file(&self, file: Option<P<'db, SourceFile<'db>>>) {
        self.file.set(file);
    }
    pub fn set_location(&self, loc: TextRange) {
        self.loc.set(loc.is_valid().then_some(loc));
    }
    pub fn set_category(&self, category: Category) {
        self.category.set(DiagnosticCategory(category));
    }
    pub fn set_skipped_on_no_emit(&self) {
        self.skipped_on_no_emit.set(true);
    }
    pub fn set_repopulate_info(&self, info: RepopulateDiagnosticInfo) {
        // A later incremental build can read this record after the checker's scratch region is gone.
        let _outer = tsrs_core::arena::escape_for_diagnostic();
        self.repopulate_info.set(Some(P::new_owned(self.db, info)));
    }
}

// Go's chaining setters return the *Diagnostic; `P` is a foreign type, so they live on an extension trait.
pub trait DiagnosticExt<'db> {
    /// Mark cooked JS arguments before localization or build info serialization.
    fn set_js_message_args(self, indices: &[usize]) -> P<'db, Diagnostic<'db>>;
    fn set_message_chain(
        self,
        message_chain: &[P<'db, Diagnostic<'db>>],
    ) -> P<'db, Diagnostic<'db>>;
    fn add_message_chain(
        self,
        message_chain: impl Into<Option<P<'db, Diagnostic<'db>>>>,
    ) -> P<'db, Diagnostic<'db>>;
    fn set_related_info(
        self,
        related_information: &[P<'db, Diagnostic<'db>>],
    ) -> P<'db, Diagnostic<'db>>;
    fn add_related_info(
        self,
        related_information: impl Into<Option<P<'db, Diagnostic<'db>>>>,
    ) -> P<'db, Diagnostic<'db>>;
    fn clone_diagnostic(self) -> P<'db, Diagnostic<'db>>;
    fn copy_deep(self) -> P<'db, Diagnostic<'db>>;
}

impl<'db> DiagnosticExt<'db> for P<'db, Diagnostic<'db>> {
    fn set_js_message_args(self, indices: &[usize]) -> P<'db, Diagnostic<'db>> {
        let mut mask = 0;
        for &index in indices {
            assert!(index < self.message_args.len() && index < u8::BITS as usize);
            mask |= 1 << index;
        }
        self.js_arg_mask.set(mask);
        self
    }

    fn set_message_chain(
        self,
        message_chain: &[P<'db, Diagnostic<'db>>],
    ) -> P<'db, Diagnostic<'db>> {
        // Diagnostics outlive a scratch region (one file's emit) they are reported in.
        let _outer = tsrs_core::arena::escape_for_diagnostic();
        self.message_chain.set(alloc_slice(self.db, message_chain));
        self
    }

    fn add_message_chain(
        self,
        message_chain: impl Into<Option<P<'db, Diagnostic<'db>>>>,
    ) -> P<'db, Diagnostic<'db>> {
        // Diagnostics outlive a scratch region (one file's emit) they are reported in.
        let _outer = tsrs_core::arena::escape_for_diagnostic();
        if let Some(message_chain) = message_chain.into() {
            let mut chain = self.message_chain.get().to_vec();
            chain.push(message_chain);
            self.message_chain.set(alloc_slice(self.db, &chain));
        }
        self
    }

    fn set_related_info(
        self,
        related_information: &[P<'db, Diagnostic<'db>>],
    ) -> P<'db, Diagnostic<'db>> {
        // Diagnostics outlive a scratch region (one file's emit) they are reported in.
        let _outer = tsrs_core::arena::escape_for_diagnostic();
        self.related_information.set(alloc_slice(self.db, related_information));
        self
    }

    fn add_related_info(
        self,
        related_information: impl Into<Option<P<'db, Diagnostic<'db>>>>,
    ) -> P<'db, Diagnostic<'db>> {
        // Diagnostics outlive a scratch region (one file's emit) they are reported in.
        let _outer = tsrs_core::arena::escape_for_diagnostic();
        if let Some(related_information) = related_information.into() {
            let mut related = self.related_information.get().to_vec();
            related.push(related_information);
            self.related_information.set(alloc_slice(self.db, &related));
        }
        self
    }

    fn clone_diagnostic(self) -> P<'db, Diagnostic<'db>> {
        // Diagnostics outlive a scratch region (one file's emit) they are reported in.
        let _outer = tsrs_core::arena::escape_for_diagnostic();
        crate::store(
            self.db,
            Diagnostic {
                db: self.db,
                file: OwnedCell::new(self.file.get()),
                loc: OwnedCell::new(self.loc.get()),
                code: self.code,
                category: OwnedCell::new(self.category.get()),
                message: self.message.clone(),
                message_args: self.message_args.clone(),
                js_arg_mask: OwnedCell::new(self.js_arg_mask.get()),
                message_chain: OwnedCell::new(self.message_chain.get()),
                related_information: OwnedCell::new(self.related_information.get()),
                reports_unnecessary: self.reports_unnecessary,
                reports_deprecated: self.reports_deprecated,
                skipped_on_no_emit: OwnedCell::new(self.skipped_on_no_emit.get()),
                repopulate_info: OwnedCell::new(self.repopulate_info.get()),
            },
        )
    }

    /// Watch sessions copy the diagnostic, its chain and related information out of a retiring
    /// region. Only the file still needs its original region. Immutable text is shared by its owners.
    fn copy_deep(self) -> P<'db, Diagnostic<'db>> {
        let message_chain: Vec<P<'db, Diagnostic<'db>>> =
            self.message_chain.get().iter().map(|d| d.copy_deep()).collect();
        let related_information: Vec<P<'db, Diagnostic<'db>>> =
            self.related_information.get().iter().map(|d| d.copy_deep()).collect();
        crate::store(
            self.db,
            Diagnostic {
                db: self.db,
                file: OwnedCell::new(self.file.get()),
                loc: OwnedCell::new(self.loc.get()),
                code: self.code,
                category: OwnedCell::new(self.category.get()),
                message: self.message.clone(),
                message_args: self.message_args.clone(),
                js_arg_mask: OwnedCell::new(self.js_arg_mask.get()),
                message_chain: OwnedCell::new(alloc_slice(self.db, &message_chain)),
                related_information: OwnedCell::new(alloc_slice(self.db, &related_information)),
                reports_unnecessary: self.reports_unnecessary,
                reports_deprecated: self.reports_deprecated,
                skipped_on_no_emit: OwnedCell::new(self.skipped_on_no_emit.get()),
                repopulate_info: OwnedCell::new(
                    self.repopulate_info.get().map(|info| P::new_owned(self.db, (*info).clone())),
                ),
            },
        )
    }
}

impl Diagnostic<'_> {
    // Go `Localize(locale)`; only English messages are ported.
    pub fn localize(&self) -> String {
        let text = self.message_text();
        if !text.is_empty() {
            return text.to_string();
        }
        diagnostics::localize(
            self.message().as_ref(),
            self.message_key(),
            &self.display_message_args(),
        )
    }

    // Raw text and arguments read back from JSON must never be interpreted as cooked values.
    fn map_js_args(&self, render: fn(&str) -> Cow<'_, str>) -> Cow<'_, [String]> {
        let mut args = Cow::Borrowed(self.message_args.as_slice());
        let mut mask = self.js_arg_mask.get();
        while mask != 0 {
            let index = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if let Cow::Owned(text) = render(&self.message_args[index]) {
                args.to_mut()[index] = text;
            }
        }
        args
    }

    /// Go JSON replaces each invalid byte, while localization replaces a run once.
    pub fn serialized_message_args(&self) -> Vec<String> {
        self.map_js_args(tsrs_core::stringutil::js_string_for_json).into_owned()
    }

    // displayMessageArgs substitutes the original text for a complete alias span when a diagnostic argument
    // exactly matches the virtual alias. Stored arguments remain unchanged for code fixes and serialization.
    // diagnostic.go:134
    fn display_message_args(&self) -> Cow<'_, [String]> {
        let mut args = self.map_js_args(tsrs_core::stringutil::js_string_for_display);
        let Some(file) = self.file.get() else {
            return args;
        };
        if !self.source().is_empty() {
            return args;
        }
        let Some(loc) = self.loc.get() else {
            return args;
        };
        let Some(segment) = tsrs_spanmap::alias_for_virtual_span(file.span_map(), loc) else {
            return args;
        };
        let virtual_text = file.text();
        let original_text = file.original_text();
        if segment.virtual_end > virtual_text.len() as u32
            || segment.original_end > original_text.len() as u32
        {
            return args;
        }
        // Go slices at byte offsets, which need not fall on character boundaries (the original name is then
        // converted lossily).
        let virtual_name =
            &virtual_text.as_bytes()[segment.virtual_start as usize..segment.virtual_end as usize];
        let original_name = &original_text.as_bytes()
            [segment.original_start as usize..segment.original_end as usize];
        for i in 0..args.len() {
            if args[i].as_bytes() == virtual_name {
                args.to_mut()[i] = tsrs_core::utf8::from_utf8_lossy(original_name).into_owned();
            }
        }
        args
    }
}

// For debugging only.
impl fmt::Display for Diagnostic<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.localize())
    }
}

impl fmt::Debug for Diagnostic<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Diagnostic({}, {:?}, {})", self.code, self.loc.get(), self.localize())
    }
}

pub fn new_diagnostic<'db>(
    db: crate::Db<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
    loc: impl Into<Option<TextRange>>,
    message: &MessageView<'_>,
    args: &[&dyn fmt::Display],
) -> P<'db, Diagnostic<'db>> {
    diagnostic_with_message(db, file, loc.into(), message.into(), args)
}

fn diagnostic_with_message<'db>(
    db: crate::Db<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
    loc: Option<TextRange>,
    message: DiagnosticMessage,
    args: &[&dyn fmt::Display],
) -> P<'db, Diagnostic<'db>> {
    let _outer = tsrs_core::arena::escape_for_diagnostic();
    let view = message.view();
    crate::store(
        db,
        Diagnostic {
            db,
            file: OwnedCell::new(file),
            loc: OwnedCell::new(loc.filter(|loc| loc.is_valid())),
            code: view.code(),
            category: OwnedCell::new(DiagnosticCategory(view.category())),
            message_args: diagnostics::stringify_args(args),
            js_arg_mask: OwnedCell::new(0),
            message_chain: OwnedCell::new(&[]),
            related_information: OwnedCell::new(&[]),
            reports_unnecessary: view.reports_unnecessary(),
            reports_deprecated: view.reports_deprecated(),
            message: MessageData::Direct(message),
            skipped_on_no_emit: OwnedCell::new(false),
            repopulate_info: OwnedCell::new(None),
        },
    )
}

// diagnostic.go:166
pub fn new_diagnostic_from_serialized<'db, 'a>(
    db: crate::Db<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
    loc: TextRange,
    code: i32,
    category: Category,
    message: impl Into<SerializedMessage<'a>>,
    message_args: Vec<String>,
    message_chain: &[P<'db, Diagnostic<'db>>],
    related_information: &[P<'db, Diagnostic<'db>>],
    reports_unnecessary: bool,
    reports_deprecated: bool,
    skipped_on_no_emit: bool,
) -> P<'db, Diagnostic<'db>> {
    // Diagnostics outlive a scratch region (one file's emit) they are reported in.
    let _outer = tsrs_core::arena::escape_for_diagnostic();
    crate::store(
        db,
        Diagnostic {
            db,
            file: OwnedCell::new(file),
            loc: OwnedCell::new(loc.is_valid().then_some(loc)),
            code,
            category: OwnedCell::new(DiagnosticCategory(category)),
            message: MessageData::serialized(message.into()),
            message_args,
            js_arg_mask: OwnedCell::new(0),
            message_chain: OwnedCell::new(alloc_slice(db, message_chain)),
            related_information: OwnedCell::new(alloc_slice(db, related_information)),
            reports_unnecessary,
            reports_deprecated,
            skipped_on_no_emit: OwnedCell::new(skipped_on_no_emit),
            repopulate_info: OwnedCell::new(None),
        },
    )
}

pub fn new_diagnostic_chain<'db>(
    db: crate::Db<'db>,
    chain: impl Into<Option<P<'db, Diagnostic<'db>>>>,
    message: &'static Message,
    args: &[&dyn fmt::Display],
) -> P<'db, Diagnostic<'db>> {
    if let Some(chain) = chain.into() {
        return new_diagnostic(db, chain.file.get(), chain.loc.get(), message, args)
            .add_message_chain(chain)
            .set_related_info(chain.related_information.get());
    }
    new_diagnostic(db, None, None, message, args)
}

/// A message outside the catalog owns its run-time text independently of the current region.
pub fn new_ad_hoc_message(message: &str) -> DiagnosticMessage {
    DiagnosticMessage(DirectMessage::Runtime(Arc::from(message)))
}

pub fn new_compiler_diagnostic<'db>(
    db: crate::Db<'db>,
    message: impl Into<DiagnosticMessage>,
    args: &[&dyn fmt::Display],
) -> P<'db, Diagnostic<'db>> {
    diagnostic_with_message(db, None, None, message.into(), args)
}

// NewExternalDiagnostic creates a diagnostic reported by an external source such as a content mapper.
// The message text is already localized (the external source owns localization) and the code is shown
// with the given source prefix (e.g. "vue") instead of "TS". The location refers to the file's original,
// untransformed content.
pub fn new_external_diagnostic<'db>(
    db: crate::Db<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
    loc: TextRange,
    source: &str,
    category: Category,
    code: i32,
    message_text: &str,
) -> P<'db, Diagnostic<'db>> {
    // Diagnostics outlive a scratch region (one file's emit) they are reported in.
    let _outer = tsrs_core::arena::escape_for_diagnostic();
    crate::store(
        db,
        Diagnostic {
            db,
            file: OwnedCell::new(file),
            loc: OwnedCell::new(loc.is_valid().then_some(loc)),
            code,
            category: OwnedCell::new(DiagnosticCategory(category)),
            message: MessageData::serialized(SerializedMessage {
                source,
                message_text,
                ..Default::default()
            }),
            message_args: Vec::new(),
            js_arg_mask: OwnedCell::new(0),
            message_chain: OwnedCell::new(&[]),
            related_information: OwnedCell::new(&[]),
            reports_unnecessary: false,
            reports_deprecated: false,
            skipped_on_no_emit: OwnedCell::new(false),
            repopulate_info: OwnedCell::new(None),
        },
    )
}

// Go guards this with a mutex; in the port each owner holds the collection mutably.
#[derive(Default, Clone)]
pub struct DiagnosticsCollection<'db> {
    count: usize,
    file_diagnostics: FxHashMap<Path, Vec<P<'db, Diagnostic<'db>>>>,
    file_diagnostics_sorted: FxHashSet<Path>,
    non_file_diagnostics: Vec<P<'db, Diagnostic<'db>>>,
    non_file_diagnostics_sorted: bool,
    unreported_outside_piece: FxHashSet<P<'db, Diagnostic<'db>>>,
    diagnostic_index: FxHashMap<DiagnosticLocationKey<'db>, P<'db, Diagnostic<'db>>>,
    diagnostic_collisions: FxHashMap<DiagnosticLocationKey<'db>, Vec<P<'db, Diagnostic<'db>>>>,
}

impl<'db> DiagnosticsCollection<'db> {
    /// The number of distinct diagnostics added so far.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Cached reports inside these statements belong to the piece even if the checker skips their checks.
    /// Keep earlier reports elsewhere in the file only if checking the piece reports them again.
    pub fn begin_file_piece(&mut self, file: P<'db, SourceFile<'db>>, span: Option<TextRange>) {
        self.unreported_outside_piece = self
            .file_diagnostics
            .get(file.path())
            .into_iter()
            .flatten()
            .copied()
            .filter(|d| !span.is_some_and(|s| d.loc().is_some_and(|loc| loc.contained_by(s))))
            .collect();
    }

    pub fn finish_file_piece(
        &mut self,
        file: P<'db, SourceFile<'db>>,
    ) -> Vec<P<'db, Diagnostic<'db>>> {
        let excluded = std::mem::take(&mut self.unreported_outside_piece);
        let mut diagnostics = self.get_diagnostics_for_file(file);
        if !excluded.is_empty() {
            diagnostics.retain(|d| !excluded.contains(d));
        }
        diagnostics
    }

    pub fn add(&mut self, diagnostic: P<'db, Diagnostic<'db>>) -> P<'db, Diagnostic<'db>> {
        let key = get_diagnostic_location_key(diagnostic);
        match self.diagnostic_index.entry(key) {
            Entry::Vacant(e) => {
                e.insert(diagnostic);
            }
            Entry::Occupied(e) => {
                let existing = *e.get();
                if equal_diagnostics(existing, diagnostic) {
                    self.unreported_outside_piece.remove(&existing);
                    return existing;
                }
                let collisions = self.diagnostic_collisions.entry(e.key().clone()).or_default();
                if let Some(result) = collisions.iter().find_map(|&collision| {
                    if equal_diagnostics(collision, diagnostic) { Some(collision) } else { None }
                }) {
                    self.unreported_outside_piece.remove(&result);
                    return result;
                }
                collisions.push(diagnostic);
            }
        }

        self.count += 1;

        if let Some(file) = diagnostic.file() {
            // Look up before cloning: a clone of the file's `Path` (an `Arc`) is an atomic increment on a counter that
            // every checker adding a diagnostic of that file writes.
            let path = file.path();
            match self.file_diagnostics.get_mut(path) {
                Some(diagnostics) => diagnostics.push(diagnostic),
                None => {
                    self.file_diagnostics.insert(path.clone(), vec![diagnostic]);
                }
            }
            self.file_diagnostics_sorted.remove(path);
        } else {
            self.non_file_diagnostics.push(diagnostic);
            self.non_file_diagnostics_sorted = false;
        }
        diagnostic
    }

    pub fn get_global_diagnostics(&mut self) -> Vec<P<'db, Diagnostic<'db>>> {
        self.get_global_diagnostics_locked()
    }

    fn get_global_diagnostics_locked(&mut self) -> Vec<P<'db, Diagnostic<'db>>> {
        if !self.non_file_diagnostics_sorted {
            self.non_file_diagnostics.sort_by(|a, b| compare_diagnostics(*a, *b));
            self.non_file_diagnostics_sorted = true;
        }
        self.non_file_diagnostics.clone()
    }

    pub fn get_diagnostics_for_file(
        &mut self,
        file: P<'db, SourceFile<'db>>,
    ) -> Vec<P<'db, Diagnostic<'db>>> {
        self.get_diagnostics_for_file_locked(file)
    }

    fn get_diagnostics_for_file_locked(
        &mut self,
        file: P<'db, SourceFile<'db>>,
    ) -> Vec<P<'db, Diagnostic<'db>>> {
        let path = file.path().clone();
        if !self.file_diagnostics_sorted.contains(&path) {
            if let Some(diagnostics) = self.file_diagnostics.get_mut(&path) {
                diagnostics.sort_by(|a, b| compare_diagnostics(*a, *b));
            }
            self.file_diagnostics_sorted.insert(path.clone());
        }
        self.file_diagnostics.get(&path).cloned().unwrap_or_default()
    }

    pub fn get_diagnostics(&self) -> Vec<P<'db, Diagnostic<'db>>> {
        let mut diagnostics = Vec::with_capacity(self.count);
        diagnostics.extend_from_slice(&self.non_file_diagnostics);
        // sorted by compare_diagnostics below, which orders by file first; the stable sort keeps each file's own order
        diagnostics.extend(self.file_diagnostics.values().flat_map(|diags| diags.iter().copied()));
        diagnostics.sort_by(|a, b| compare_diagnostics(*a, *b));
        diagnostics
    }
}

/// Keyed by the file's path as Go keys by file name; it holds the file and compares and hashes its path, so that
/// building a key does not clone the path's `Arc` (a contended atomic when many checkers report diagnostics of one
/// file: drizzle-orm's 10,846 errors at 32 checkers).
#[derive(Clone)]
struct DiagnosticLocationKey<'db> {
    file: Option<P<'db, SourceFile<'db>>>,
    loc: Option<TextRange>,
    code: i32,
}

impl PartialEq for DiagnosticLocationKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.loc == other.loc
            && self.code == other.code
            && self.file.as_ref().map(|f| f.path()) == other.file.as_ref().map(|f| f.path())
    }
}

impl Eq for DiagnosticLocationKey<'_> {}

impl std::hash::Hash for DiagnosticLocationKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.file.as_ref().map(|f| f.path()).hash(state);
        self.loc.hash(state);
        self.code.hash(state);
    }
}

fn get_diagnostic_location_key<'db>(
    diagnostic: P<'db, Diagnostic<'db>>,
) -> DiagnosticLocationKey<'db> {
    DiagnosticLocationKey {
        file: diagnostic.file(),
        loc: diagnostic.loc(),
        code: diagnostic.code(),
    }
}

fn get_diagnostic_path<'s>(d: Option<&'s SourceFile<'_>>) -> &'s str {
    match d {
        Some(file) => file.file_name(),
        None => "",
    }
}

/// Mark the diagnostic and its arena-backed records, message chain and related information as escaped.
/// Runtime message text and build-info keys are independently owned.
///
/// A diagnostic can share those with one made elsewhere: `clone_diagnostic` copies the references, so a
/// merged copy in another region (or the thread arena) still points into the region of the diagnostic it was
/// cloned from.
pub fn note_diagnostic_escape<'db>(d: P<'db, Diagnostic<'db>>) {
    use tsrs_core::arena::note_escape;
    note_escape(d.addr());
    if let Some(info) = d.repopulate_info() {
        note_escape(info.addr());
    }
    for list in [d.message_chain(), d.related_information()] {
        if !list.is_empty() {
            note_escape(list.as_ptr().addr());
        }
        for &item in list {
            note_diagnostic_escape(item);
        }
    }
}

pub fn equal_diagnostics<'db>(d1: P<'db, Diagnostic<'db>>, d2: P<'db, Diagnostic<'db>>) -> bool {
    if d1 == d2 {
        return true;
    }
    equal_diagnostics_no_related_info(d1, d2)
        && slices_equal_func(d1.related_information(), d2.related_information(), equal_diagnostics)
}

pub fn equal_diagnostics_no_related_info<'db>(
    d1: P<'db, Diagnostic<'db>>,
    d2: P<'db, Diagnostic<'db>>,
) -> bool {
    if d1 == d2 {
        return true;
    }
    get_diagnostic_path(d1.file().as_deref()) == get_diagnostic_path(d2.file().as_deref())
        && d1.loc() == d2.loc()
        && d1.code() == d2.code()
        && d1.category() == d2.category()
        && d1.source() == d2.source()
        && get_diagnostic_message_identity(&d1) == get_diagnostic_message_identity(&d2)
        && d1.message_args() == d2.message_args()
        && slices_equal_func(d1.message_chain(), d2.message_chain(), equal_message_chain)
}

fn slices_equal_func<'db>(
    a: &[P<'db, Diagnostic<'db>>],
    b: &[P<'db, Diagnostic<'db>>],
    eq: fn(P<'db, Diagnostic<'db>>, P<'db, Diagnostic<'db>>) -> bool,
) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| eq(*x, *y))
}

fn get_diagnostic_message_identity<'s>(diagnostic: &'s Diagnostic<'_>) -> &'s str {
    if !diagnostic.message_text().is_empty() {
        return diagnostic.message_text();
    }
    if let Some(message) = diagnostic.message()
        && diagnostic.code() == -1
    {
        return message.text();
    }
    diagnostic.message_key().as_str()
}

fn equal_message_chain<'db>(c1: P<'db, Diagnostic<'db>>, c2: P<'db, Diagnostic<'db>>) -> bool {
    if c1 == c2 {
        return true;
    }
    c1.code() == c2.code()
        && c1.message_args() == c2.message_args()
        && slices_equal_func(c1.message_chain(), c2.message_chain(), equal_message_chain)
}

fn compare_strings(a: &str, b: &str) -> Ordering {
    a.cmp(b)
}

// Go `slices.Compare` over []string.
fn compare_string_slices(a: &[String], b: &[String]) -> Ordering {
    a.cmp(b)
}

fn compare_message_chain_size<'db>(
    c1: &[P<'db, Diagnostic<'db>>],
    c2: &[P<'db, Diagnostic<'db>>],
) -> Ordering {
    let c = c2.len().cmp(&c1.len());
    if c != Ordering::Equal {
        return c;
    }
    for (i, element) in c1.iter().enumerate() {
        let c = compare_message_chain_size((*element).message_chain(), c2[i].message_chain());
        if c != Ordering::Equal {
            return c;
        }
    }
    Ordering::Equal
}

fn compare_message_chain_content<'db>(
    c1: &[P<'db, Diagnostic<'db>>],
    c2: &[P<'db, Diagnostic<'db>>],
) -> Ordering {
    for (i, element) in c1.iter().enumerate() {
        let c = compare_string_slices((*element).message_args(), c2[i].message_args());
        if c != Ordering::Equal {
            return c;
        }
        if !(*element).message_chain().is_empty() {
            let c =
                compare_message_chain_content((*element).message_chain(), c2[i].message_chain());
            if c != Ordering::Equal {
                return c;
            }
        }
    }
    Ordering::Equal
}

fn compare_related_info<'db>(
    r1: &[P<'db, Diagnostic<'db>>],
    r2: &[P<'db, Diagnostic<'db>>],
) -> Ordering {
    let c = r2.len().cmp(&r1.len());
    if c != Ordering::Equal {
        return c;
    }
    for (i, element) in r1.iter().enumerate() {
        let c = compare_diagnostics(*element, r2[i]);
        if c != Ordering::Equal {
            return c;
        }
    }
    Ordering::Equal
}

pub fn compare_diagnostics<'db>(
    d1: P<'db, Diagnostic<'db>>,
    d2: P<'db, Diagnostic<'db>>,
) -> Ordering {
    if d1 == d2 {
        return Ordering::Equal;
    }
    let mut c = compare_strings(
        get_diagnostic_path(d1.file().as_deref()),
        get_diagnostic_path(d2.file().as_deref()),
    );
    if c != Ordering::Equal {
        return c;
    }
    c = d1.loc().cmp(&d2.loc());
    if c != Ordering::Equal {
        return c;
    }
    c = d1.code().cmp(&d2.code());
    if c != Ordering::Equal {
        return c;
    }
    c = d1.category().cmp(&d2.category());
    if c != Ordering::Equal {
        return c;
    }
    c = compare_strings(d1.source(), d2.source());
    if c != Ordering::Equal {
        return c;
    }
    c = compare_strings(get_diagnostic_message_identity(&d1), get_diagnostic_message_identity(&d2));
    if c != Ordering::Equal {
        return c;
    }
    c = compare_string_slices(d1.message_args(), d2.message_args());
    if c != Ordering::Equal {
        return c;
    }
    c = compare_message_chain_size(d1.message_chain(), d2.message_chain());
    if c != Ordering::Equal {
        return c;
    }
    c = compare_message_chain_content(d1.message_chain(), d2.message_chain());
    if c != Ordering::Equal {
        return c;
    }
    compare_related_info(d1.related_information(), d2.related_information())
}

// diagnostic.go NewDiagnosticFromText: a diagnostic whose message is already-localized text (the native API
// receives these from clients, e.g. `configFileParsingDiagnostics`).
pub fn new_diagnostic_from_text<'db>(
    db: crate::Db<'db>,
    file: Option<P<'db, SourceFile<'db>>>,
    loc: TextRange,
    code: i32,
    category: Category,
    message_text: &str,
    message_chain: &[P<'db, Diagnostic<'db>>],
    related_information: &[P<'db, Diagnostic<'db>>],
    reports_unnecessary: bool,
    reports_deprecated: bool,
) -> P<'db, Diagnostic<'db>> {
    crate::store(
        db,
        Diagnostic {
            db,
            file: OwnedCell::new(file),
            loc: OwnedCell::new(loc.is_valid().then_some(loc)),
            code,
            category: OwnedCell::new(DiagnosticCategory(category)),
            message: MessageData::serialized(SerializedMessage {
                message_text,
                ..Default::default()
            }),
            message_args: Vec::new(),
            js_arg_mask: OwnedCell::new(0),
            message_chain: OwnedCell::new(alloc_slice(db, message_chain)),
            related_information: OwnedCell::new(alloc_slice(db, related_information)),
            reports_unnecessary,
            reports_deprecated,
            skipped_on_no_emit: OwnedCell::new(false),
            repopulate_info: OwnedCell::new(None),
        },
    )
}
