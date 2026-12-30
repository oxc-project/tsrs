use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rustc_hash::FxHashMap;

use tsrs_ast::{SourceFile, SourceFileParseOptions};
use tsrs_compiler::DuplicateSourceFile;
use tsrs_contentmapper::SourceFiles;
use tsrs_core::{Locale, P, ScriptKind, ensure_script_kind_from_file_name};

use crate::overlayfs::{FileHandle, Hash128};
use crate::refcountcache::{RefCountCache, RefCountCacheOptions, new_ref_count_cache};

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct ParseCacheKey {
    // Go embeds ast.SourceFileParseOptions.
    source_file_parse_options: SourceFileParseOptions,
    script_kind: ScriptKind,
    hash: Hash128,
}

// parsecache.go:22
pub fn new_parse_cache_key(
    options: SourceFileParseOptions,
    hash: Hash128,
    mut script_kind: ScriptKind,
) -> ParseCacheKey {
    if script_kind == ScriptKind::Unknown {
        script_kind = ensure_script_kind_from_file_name(&options.file_name);
    }
    ParseCacheKey { source_file_parse_options: options, hash, script_kind }
}

// ContentMappedParseCacheKey identifies the complete output bundle for one mapped input. Hash folds the
// original content, mapper transform identity, and diagnostic locale together.
// parsecache.go:39
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct ContentMappedParseCacheKey {
    // Go embeds ast.SourceFileParseOptions.
    pub source_file_parse_options: SourceFileParseOptions,
    pub hash: Hash128,
}

// parsecache.go:44 (Go writes each Uint128 as its Hi then its Lo word, little-endian; a u128's little-endian bytes
// are the Lo word's, then the Hi word's.)
pub(crate) fn content_mapped_parse_cache_key(
    options: SourceFileParseOptions,
    raw_hash: Hash128,
    transform_identity: Hash128,
    diagnostic_locale: &Locale,
) -> ContentMappedParseCacheKey {
    let locale = diagnostic_locale.string();
    let mut buf = Vec::with_capacity(32 + locale.len());
    for hash in [raw_hash, transform_identity] {
        let bytes = hash.to_le_bytes();
        buf.extend_from_slice(&bytes[8..16]);
        buf.extend_from_slice(&bytes[0..8]);
    }
    buf.extend_from_slice(locale.as_bytes());
    ContentMappedParseCacheKey {
        source_file_parse_options: options,
        hash: xxhash_rust::xxh3::xxh3_128(&buf),
    }
}

// parsecache.go:55
// parseCacheKeyForFile reconstructs the ordinary parse-cache key for a source file held by a program.
pub fn parse_cache_key_for_file<'db>(file: P<'db, SourceFile<'db>>) -> ParseCacheKey {
    new_parse_cache_key(file.parse_options().clone(), file.hash.get(), file.script_kind())
}

// parsecache.go:59
pub fn content_mapped_parse_cache_key_for_file<'db>(
    file: P<'db, SourceFile<'db>>,
) -> ContentMappedParseCacheKey {
    ContentMappedParseCacheKey {
        source_file_parse_options: file.content_mapper_parse_options(),
        hash: file.hash.get(),
    }
}

// parsecache.go:64
// parseCacheKeyForDuplicate reconstructs an ordinary parse-cache key for a deduplicated source file.
pub(crate) fn parse_cache_key_for_duplicate(file: &DuplicateSourceFile) -> ParseCacheKey {
    new_parse_cache_key(file.parse_options.clone(), file.hash, file.script_kind)
}

// parsecache.go:68
pub fn content_mapped_parse_cache_key_for_duplicate(
    file: &DuplicateSourceFile,
) -> ContentMappedParseCacheKey {
    ContentMappedParseCacheKey {
        source_file_parse_options: file.content_mapper_parse_options.clone(),
        hash: file.hash,
    }
}

pub type ParseCache<'db> = RefCountCache<
    'db,
    ParseCacheKey,
    P<'db, SourceFile<'db>>,
    Arc<dyn FileHandle>,
    Option<Arc<ParseRegistration>>,
>;

/// Tracks the parse-cache references acquired by one snapshot clone, in both the parse cache and the
/// content-mapped parse cache.
///
/// `compilerHost::get_source_file` and `get_content_mapped_source_files` acquire them for the programs it builds,
/// with program-update refs and derefs in `Project::create_program`. They are handed to the new snapshot, which
/// releases them in `Snapshot::dispose`.
///
/// If the clone unwinds before a snapshot exists (a panic while building
/// a program, e.g. the module resolver's `Unexpected moduleResolution`), nothing else would release them: the
/// clone rolls them back with this record to release the entries.
#[derive(Default)]
pub struct ParseCacheJournal {
    parsed: Mutex<FxHashMap<ParseCacheKey, i64>>,
    content_mapped: Mutex<FxHashMap<ContentMappedParseCacheKey, i64>>,
}

fn journal_add<K: std::hash::Hash + Eq>(held: &Mutex<FxHashMap<K, i64>>, key: K, delta: i64) {
    *held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(key).or_default() +=
        delta;
}

impl ParseCacheJournal {
    pub(crate) fn acquire<'db>(
        &self,
        cache: &ParseCache<'db>,
        key: ParseCacheKey,
        fh: Arc<dyn FileHandle>,
    ) -> P<'db, SourceFile<'db>> {
        let file = cache.acquire(&key, fh);
        journal_add(&self.parsed, key, 1);
        file
    }

    pub(crate) fn ref_(&self, cache: &ParseCache<'_>, key: ParseCacheKey) {
        cache.ref_(&key);
        journal_add(&self.parsed, key, 1);
    }

    pub(crate) fn deref(&self, cache: &ParseCache<'_>, key: &ParseCacheKey) {
        cache.deref(key);
        journal_add(&self.parsed, key.clone(), -1);
    }

    pub(crate) fn acquire_content_mapped<'db>(
        &self,
        cache: &ContentMappedParseCache<'db>,
        key: &ContentMappedParseCacheKey,
        produce: impl FnOnce() -> Result<SourceFiles<'db>, tsrs_contentmapper::Error>,
    ) -> Result<SourceFiles<'db>, tsrs_contentmapper::Error> {
        let files = cache.acquire_for_snapshot(key, produce)?;
        journal_add(&self.content_mapped, key.clone(), 1);
        Ok(files)
    }

    pub(crate) fn ref_content_mapped(
        &self,
        cache: &ContentMappedParseCache<'_>,
        key: ContentMappedParseCacheKey,
    ) {
        cache.ref_(&key);
        journal_add(&self.content_mapped, key, 1);
    }

    pub(crate) fn deref_content_mapped(
        &self,
        cache: &ContentMappedParseCache<'_>,
        key: &ContentMappedParseCacheKey,
    ) {
        cache.deref(key);
        journal_add(&self.content_mapped, key.clone(), -1);
    }

    /// Releases every reference this clone still holds (its programs never reached a snapshot).
    pub(crate) fn roll_back<'db>(
        &self,
        cache: &ParseCache<'db>,
        content_mapped: &ContentMappedParseCache<'db>,
    ) {
        let held = std::mem::take(
            &mut *self.parsed.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        #[expect(
            clippy::iter_over_hash_type,
            reason = "refcount decrements on distinct keys commute (no Go counterpart: Rust-only journal)"
        )]
        for (key, count) in held {
            for _ in 0..count.max(0) {
                cache.deref(&key);
            }
        }
        let held = std::mem::take(
            &mut *self.content_mapped.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        #[expect(
            clippy::iter_over_hash_type,
            reason = "refcount decrements on distinct keys commute (no Go counterpart: Rust-only journal)"
        )]
        for (key, count) in held {
            for _ in 0..count.max(0) {
                content_mapped.deref(&key);
            }
        }
    }
}

// parsecache.go:74
pub fn new_parse_cache(db: tsrs_ast::Db<'_>, options: RefCountCacheOptions) -> ParseCache<'_> {
    new_versioned_parse_cache(db, options, None)
}

#[derive(Default)]
struct LiveVersion {
    version: Arc<tsrs_ast::ApiFileVersion>,
    count: usize,
    library: Option<Arc<tsrs_parser::BundledDeclarations>>,
}
type LiveVersions = FxHashMap<ParseCacheKey, LiveVersion>;

/// Identity is shared only while at least one cache entry for this key is
/// live. A new parse after eviction gets a different client-visible ID even
/// if its source and parse options match byte for byte.
#[derive(Default)]
pub struct ParseVersions {
    live: Arc<Mutex<LiveVersions>>,
    active_nodes: AtomicUsize,
    released_nodes: AtomicUsize,
}

/// Drop the shared identity when the final reference to a parse-cache entry goes away.
pub struct ParseRegistration {
    versions: Arc<ParseVersions>,
    key: ParseCacheKey,
    nodes: usize,
}
impl Drop for ParseRegistration {
    fn drop(&mut self) {
        // These relaxed counters only guide reclamation. The cache lock and
        // the graph owner control the lifetimes of versions and records.
        self.versions.active_nodes.fetch_sub(self.nodes, Ordering::Relaxed);
        self.versions.released_nodes.fetch_add(self.nodes, Ordering::Relaxed);
        let mut live = self.versions.live.lock().unwrap();
        let version = live.get_mut(&self.key).unwrap();
        version.count -= 1;
        if version.count == 0 {
            let expired = live.remove(&self.key);
            drop(live);
            drop(expired);
        }
    }
}

impl ParseVersions {
    /// Preserve identities for the whole connection, but count syntax
    /// against the graph that allocated it.
    pub fn for_graph(&self) -> Arc<Self> {
        Arc::new(Self {
            live: Arc::clone(&self.live),
            active_nodes: AtomicUsize::new(0),
            released_nodes: AtomicUsize::new(0),
        })
    }

    fn editor_budget(&self) -> usize {
        // Relaxed counts only guide when to attempt reclamation.
        let live = self.active_nodes.load(Ordering::Relaxed);
        (live.saturating_mul(2) / 3).max(12_288)
    }

    /// The dispatcher checks pressure before locking the session. Background
    /// work can defer the attempt without losing the count of obsolete nodes.
    pub fn editor_reopen_due(&self) -> bool {
        self.released_nodes.load(Ordering::Relaxed) >= self.editor_budget()
    }

    /// Only an idle session can start a rebuild. Spend the budget even if
    /// the resulting program fails the equivalence check.
    pub fn should_reopen_editor(&self) -> bool {
        let budget = self.editor_budget();
        // Relaxed is sufficient for claiming the count. No graph data is published here.
        self.released_nodes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n >= budget).then_some(0))
            .is_ok()
    }

    /// A graph outlives its parse-cache entries. Wait for enough discarded
    /// nodes to amortize another parse of all live files. Unsuccessful
    /// attempts spend the same budget, so a fallback cannot retry every edit.
    pub fn should_rebuild(&self) -> bool {
        // A stale value only changes when we try to reopen a snapshot.
        let live = self.active_nodes.load(Ordering::Relaxed);
        let threshold = live.saturating_mul(2).max(12_288);
        // Only one concurrent update can spend a given budget.
        self.released_nodes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n >= threshold).then_some(0))
            .is_ok()
    }

    fn register(
        self: &Arc<Self>,
        key: &ParseCacheKey,
        file: &SourceFile<'_>,
        library: Option<Arc<tsrs_parser::BundledDeclarations>>,
    ) -> Arc<ParseRegistration> {
        // Deferred members contribute to the public node count, but
        // replay copies only their positions and counts into the new graph.
        let deferred = library.as_ref().map_or(0, |library| library.deferred_nodes());
        let version = {
            let mut live = self.live.lock().unwrap();
            let entry = live.entry(key.clone()).or_default();
            entry.count += 1;
            if entry.library.is_none() {
                entry.library = library;
            }
            Arc::clone(&entry.version)
        };
        file.set_api_version(version);
        // Count declaration files twice. Reopening also loses reuse of
        // the bound library graph and its cached diagnostic checks.
        let weight = if file.is_declaration_file() { 2 } else { 1 };
        let nodes = file.node_count.get().saturating_sub(deferred).max(1).saturating_mul(weight);
        // A concurrent update may see this pressure estimate a bit late.
        self.active_nodes.fetch_add(nodes, Ordering::Relaxed);
        Arc::new(ParseRegistration { versions: Arc::clone(self), key: key.clone(), nodes })
    }
}

pub fn new_versioned_parse_cache(
    db: tsrs_ast::Db<'_>,
    options: RefCountCacheOptions,
    versions: Option<Arc<ParseVersions>>,
) -> ParseCache<'_> {
    versioned_cache(db, options, versions, false)
}

/// Editor graphs can defer the bundled libraries' declaration lists.
/// An edited buffer or a host-provided library keeps the ordinary parser.
pub fn new_editor_parse_cache(
    db: tsrs_ast::Db<'_>,
    versions: Arc<ParseVersions>,
) -> ParseCache<'_> {
    let defer = !tsrs_core::ptr::shared_check::enabled()
        && std::env::var_os("TSRS_LAZY_DTS").is_none_or(|v| v != "0" && v != "off");
    if defer {
        tsrs_binder::enable_lazy_dts();
    }
    versioned_cache(db, RefCountCacheOptions::default(), Some(versions), defer)
}

fn versioned_cache(
    db: tsrs_ast::Db<'_>,
    options: RefCountCacheOptions,
    versions: Option<Arc<ParseVersions>>,
    defer: bool,
) -> ParseCache<'_> {
    new_ref_count_cache(options, move |key: &ParseCacheKey, fh: Arc<dyn FileHandle>| {
        let text = fh.content();
        let hash = fh.hash();
        let options = key.source_file_parse_options.clone();
        // File handles include overlays and user-provided implementations.
        // Only the exact embedded buffer lives for the entire graph.
        let mut library = None;
        let file = match tsrs_vfs::bundled::embedded_file(&options.file_name) {
            Some(source) if std::ptr::eq(text, source) => {
                if defer {
                    // Only this exact bundled path and parse options can reuse a plan.
                    // Drop the live-version lock before parsing in the new graph.
                    let cached = versions.as_ref().and_then(|history| {
                        history
                            .live
                            .lock()
                            .unwrap()
                            .get(key)
                            .and_then(|entry| entry.library.clone())
                    });
                    let plan = cached.unwrap_or_else(|| {
                        Arc::new(tsrs_parser::BundledDeclarations::new(
                            options,
                            source,
                            key.script_kind,
                        ))
                    });
                    let file = plan.parse(db);
                    library = Some(plan);
                    file
                } else {
                    tsrs_parser::parse_source_file_embedded(db, options, source, key.script_kind)
                }
            }
            _ => tsrs_parser::parse_source_file(db, options, text, key.script_kind),
        };
        file.hash.set(hash);
        let registration = versions.as_ref().map(|versions| versions.register(key, &file, library));
        tsrs_binder::bind_source_file(file);
        (file, registration)
    })
}

// parsecache.go:84
pub struct ContentMappedParseCache<'db> {
    // One reference owns the canonical file and all supplemental files as a bundle. Callers ref and
    // deref the canonical file only.
    cache: RefCountCache<'db, ContentMappedParseCacheKey, SourceFiles<'db>, ()>,
}

// parsecache.go:90
pub fn new_content_mapped_parse_cache<'db>(
    options: RefCountCacheOptions,
) -> ContentMappedParseCache<'db> {
    let cache = new_ref_count_cache(options, |_: &ContentMappedParseCacheKey, (): ()| {
        panic!("content-mapped source files must be produced with AcquireOrError")
    });
    ContentMappedParseCache { cache }
}

/// Owned source for one virtual input. The graph owns the parsed tree.
#[derive(Debug)]
pub struct ContentMappedFileInput {
    pub parse_options: SourceFileParseOptions,
    pub text: String,
    pub script_kind: ScriptKind,
}

/// The canonical input, if present, and the supplemental inputs in transform order.
#[derive(Debug, Default)]
pub struct ContentMappedInputs {
    pub canonical: Option<ContentMappedFileInput>,
    pub supplemental: Vec<ContentMappedFileInput>,
}

impl ContentMappedInputs {
    fn parse(self, db: tsrs_ast::Db<'_>, hash: Hash128) -> SourceFiles<'_> {
        let parse = |input: ContentMappedFileInput| {
            let file = tsrs_parser::parse_source_file_owned(
                db,
                input.parse_options,
                input.text,
                input.script_kind,
            );
            file.hash.set(hash);
            file
        };
        SourceFiles {
            canonical: self.canonical.map(parse),
            supplemental: self.supplemental.into_iter().map(parse).collect(),
        }
    }
}

/// Borrows one file from a cache lease. Exposing the underlying source file
/// would let a caller extract graph handles that outlive the lease.
#[derive(Clone, Copy)]
pub struct ContentMappedFileView<'db, 'lease> {
    file: &'lease SourceFile<'db>,
}

impl<'db, 'lease> ContentMappedFileView<'db, 'lease> {
    pub fn file_name(self) -> &'lease str {
        self.file.file_name()
    }

    pub fn text(self) -> &'lease str {
        self.file.text()
    }

    pub fn parse_options(self) -> &'lease SourceFileParseOptions {
        self.file.parse_options()
    }

    pub fn script_kind(self) -> ScriptKind {
        self.file.script_kind()
    }

    pub fn diagnostic_codes(self) -> impl ExactSizeIterator<Item = i32> + 'lease {
        self.file.diagnostics().iter().map(|diagnostic| diagnostic.code())
    }

    pub fn same_file(self, other: ContentMappedFileView<'db, '_>) -> bool {
        std::ptr::eq(self.file, other.file)
    }
}

/// One cache reference keeps a transformed file and its supplemental files together.
#[must_use = "dropping the lease releases the transformed files"]
pub struct ContentMappedSourceFileLease<'db, 'cache> {
    cache: &'cache ContentMappedParseCache<'db>,
    key: ContentMappedParseCacheKey,
    files: SourceFiles<'db>,
}

impl<'db> ContentMappedSourceFileLease<'db, '_> {
    pub fn canonical(&self) -> Option<ContentMappedFileView<'db, '_>> {
        self.files.canonical.as_deref().map(|file| ContentMappedFileView { file })
    }

    pub fn supplemental(&self) -> impl ExactSizeIterator<Item = ContentMappedFileView<'db, '_>> {
        self.files.supplemental.iter().map(|file| ContentMappedFileView { file })
    }
}

impl Drop for ContentMappedSourceFileLease<'_, '_> {
    fn drop(&mut self) {
        self.cache.deref(&self.key);
    }
}

impl<'db> ContentMappedParseCache<'db> {
    /// On a miss, obtain the owned inputs from the caller. The
    /// producer can return an arbitrary error or unwind without making its
    /// allocations depend on the lifetime of this entry.
    pub fn acquire_or_error<E>(
        &self,
        db: tsrs_ast::Db<'db>,
        identity: &ContentMappedParseCacheKey,
        produce: impl FnOnce() -> Result<ContentMappedInputs, E>,
    ) -> Result<ContentMappedSourceFileLease<'db, '_>, E> {
        let files = self.cache.acquire_or_error(identity, || {
            let inputs = produce()?;
            Ok::<_, E>((inputs.parse(db, identity.hash), ()))
        })?;
        Ok(ContentMappedSourceFileLease { cache: self, key: identity.clone(), files })
    }

    // refcountcache.go:86 AcquireOrError. The compiler's transform, parse and bind
    // share one cache entry. The snapshot journals the reference and releases it on disposal.
    fn acquire_for_snapshot<E>(
        &self,
        identity: &ContentMappedParseCacheKey,
        produce: impl FnOnce() -> Result<SourceFiles<'db>, E>,
    ) -> Result<SourceFiles<'db>, E> {
        self.cache.acquire_or_error(identity, || produce().map(|files| (files, ())))
    }

    // refcountcache.go:55
    pub fn has(&self, identity: &ContentMappedParseCacheKey) -> bool {
        self.cache.has(identity)
    }

    // refcountcache.go:105
    pub(crate) fn ref_(&self, identity: &ContentMappedParseCacheKey) {
        self.cache.ref_(identity);
    }

    // refcountcache.go:125
    pub(crate) fn deref(&self, identity: &ContentMappedParseCacheKey) {
        self.cache.deref(identity);
    }

    #[expect(clippy::len_without_is_empty, reason = "Public for the integration tests.")]
    pub fn len(&self) -> usize {
        self.cache.len()
    }
}
