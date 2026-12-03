// Minimal port of Go internal/testutil/projecttestutil (projecttestutil.go + the generated client mock),
// for this crate's tests. ATA helpers (types registry, npm executor) are not ported.

use std::fmt::Display;
use std::sync::{Arc, Mutex};

use tsrs_core::context::{Context, Locale};
use tsrs_core::tspath::{self, Path};
use tsrs_diagnostics::Message;
use tsrs_lsproto as lsproto;
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_project::client::{Client, ContentMapperSelector};
use tsrs_project::logging::{LogCollector, Logger, new_test_logger};
use tsrs_project::session::{Session, SessionInit, SessionOptions, new_session};
use tsrs_project::watch::WatcherID;

pub const TEST_TYPINGS_LOCATION: &str = "/home/src/Library/Caches/typescript";

#[derive(Clone)]
pub struct WatchFilesCall {
    #[expect(
        dead_code,
        reason = "Retained with the Go test helper record; the currently ported tests do not inspect this field."
    )]
    id: WatcherID,
    pub(crate) watchers: Vec<lsproto::FileSystemWatcher>,
}

// clientmock_generated.go (call recording only; every call succeeds unless a hook says otherwise)
#[derive(Default)]
pub struct ClientMock {
    watch_files_calls: Mutex<Vec<WatchFilesCall>>,
    unwatch_files_calls: Mutex<Vec<WatcherID>>,
    refresh_diagnostics_calls: Mutex<usize>,
    pub(crate) refresh_inlay_hints_calls: Mutex<usize>,
    pub(crate) refresh_code_lens_calls: Mutex<usize>,
    publish_diagnostics_calls: Mutex<Vec<lsproto::PublishDiagnosticsParams>>,
    pub(crate) locale: Mutex<String>,
    pub(crate) set_locale_calls: Mutex<Vec<String>>,
    get_locale_calls: Mutex<usize>,
    // Go's SetLocaleFunc: when set, `set_locale` also stores the locale `get_locale` returns.
    pub(crate) set_locale_updates_locale: std::sync::atomic::AtomicBool,
    register_content_mapper_selectors_calls: Mutex<Vec<Vec<ContentMapperSelector>>>,
    pub(crate) refresh_code_lens_func: Mutex<Option<Box<dyn Fn(&Context) + Send + Sync>>>,
    watch_files_func:
        Mutex<Option<Box<dyn Fn(&WatcherID) -> Result<(), lsproto::Error> + Send + Sync>>>,
}

impl ClientMock {
    pub(crate) fn watch_files_calls(&self) -> Vec<WatchFilesCall> {
        self.watch_files_calls.lock().unwrap().clone()
    }
    #[expect(
        dead_code,
        reason = "Part of the Go project-test helper API; the currently ported cases do not call this accessor."
    )]
    fn unwatch_files_calls(&self) -> Vec<WatcherID> {
        self.unwatch_files_calls.lock().unwrap().clone()
    }
    pub(crate) fn refresh_diagnostics_calls(&self) -> usize {
        *self.refresh_diagnostics_calls.lock().unwrap()
    }
    pub(crate) fn register_content_mapper_selectors_calls(
        &self,
    ) -> Vec<Vec<ContentMapperSelector>> {
        self.register_content_mapper_selectors_calls.lock().unwrap().clone()
    }
    pub(crate) fn get_locale_calls(&self) -> usize {
        *self.get_locale_calls.lock().unwrap()
    }
    #[expect(
        dead_code,
        reason = "Part of the Go project-test helper API; the currently ported cases do not call this accessor."
    )]
    fn publish_diagnostics_calls(&self) -> Vec<lsproto::PublishDiagnosticsParams> {
        self.publish_diagnostics_calls.lock().unwrap().clone()
    }
}

impl Client for ClientMock {
    fn watch_files(
        &self,
        _ctx: &Context,
        id: WatcherID,
        watchers: Vec<lsproto::FileSystemWatcher>,
    ) -> Result<(), lsproto::Error> {
        self.watch_files_calls.lock().unwrap().push(WatchFilesCall { id: id.clone(), watchers });
        if let Some(f) = &*self.watch_files_func.lock().unwrap() {
            return f(&id);
        }
        Ok(())
    }
    fn unwatch_files(&self, _ctx: &Context, id: WatcherID) -> Result<(), lsproto::Error> {
        self.unwatch_files_calls.lock().unwrap().push(id);
        Ok(())
    }
    fn register_content_mapper_selectors(
        &self,
        _ctx: &Context,
        selectors: Vec<ContentMapperSelector>,
    ) -> Result<(), lsproto::Error> {
        self.register_content_mapper_selectors_calls.lock().unwrap().push(selectors);
        Ok(())
    }
    fn refresh_diagnostics(&self, _ctx: &Context) -> Result<(), lsproto::Error> {
        *self.refresh_diagnostics_calls.lock().unwrap() += 1;
        Ok(())
    }
    fn publish_diagnostics(
        &self,
        _ctx: &Context,
        params: lsproto::PublishDiagnosticsParams,
    ) -> Result<(), lsproto::Error> {
        self.publish_diagnostics_calls.lock().unwrap().push(params);
        Ok(())
    }
    fn refresh_inlay_hints(&self, _ctx: &Context) -> Result<(), lsproto::Error> {
        *self.refresh_inlay_hints_calls.lock().unwrap() += 1;
        Ok(())
    }
    fn refresh_code_lens(&self, ctx: &Context) -> Result<(), lsproto::Error> {
        *self.refresh_code_lens_calls.lock().unwrap() += 1;
        if let Some(f) = &*self.refresh_code_lens_func.lock().unwrap() {
            f(ctx);
        }
        Ok(())
    }
    fn progress_start(&self, _message: &'static Message, _args: &[&dyn Display]) {}
    fn progress_finish(&self, _message: &'static Message, _args: &[&dyn Display]) {}
    fn send_telemetry(
        &self,
        _ctx: &Context,
        _telemetry: lsproto::TelemetryEvent,
    ) -> Result<(), lsproto::Error> {
        Ok(())
    }
    fn is_active(&self) -> bool {
        true
    }
    fn set_locale(&self, locale: &str) {
        self.set_locale_calls.lock().unwrap().push(locale.to_string());
        if self.set_locale_updates_locale.load(std::sync::atomic::Ordering::SeqCst) {
            locale.clone_into(&mut self.locale.lock().unwrap());
        }
    }
    fn get_locale(&self) -> Locale {
        *self.get_locale_calls.lock().unwrap() += 1;
        Locale(self.locale.lock().unwrap().clone())
    }
}

pub struct SessionUtils {
    #[expect(
        dead_code,
        reason = "Retained with the Go test helper record; the currently ported tests do not inspect this field."
    )]
    current_directory: String,
    fs_from_file_map: Arc<tsrs_vfs::iovfs::IoVFS<vfstest::MapFS>>,
    fs: Arc<dyn FS>,
    client: Arc<ClientMock>,
    #[expect(
        dead_code,
        reason = "Retained with the Go test helper record; the currently ported tests do not inspect this field."
    )]
    logger: Arc<dyn LogCollector>,
}

impl SessionUtils {
    pub(crate) fn map_fs(&self) -> &vfstest::MapFS {
        self.fs_from_file_map.fsys()
    }

    // projecttestutil.go:127
    // WatchesFile reports whether any registered file watcher would match the given
    // file path. It handles both absolute glob patterns and relative patterns with
    // a base URI. On case-insensitive file systems the paths in glob patterns are
    // lowercased, so callers should pass the lowercased path.
    pub(crate) fn watches_file(&self, file_path: &str) -> bool {
        for call in self.client.watch_files_calls() {
            if call.watchers.iter().any(|watcher| {
                if let Some(pattern) = &watcher.glob_pattern.pattern {
                    if let Ok(g) = tsrs_core::glob::parse(pattern)
                        && g.match_(file_path)
                    {
                        return true;
                    }
                } else if let Some(rp) = &watcher.glob_pattern.relative_pattern {
                    let base_uri = rp.base_uri.uri.as_ref().unwrap().0.clone();
                    // Convert base URI (e.g. "file:///home/projects") to a directory path
                    // with trailing separator for proper prefix matching on path boundaries.
                    let base_dir = tspath::ensure_trailing_directory_separator(
                        &lsproto::DocumentUri(base_uri).file_name(),
                    );
                    if let Some(relative_path) = file_path.strip_prefix(base_dir.as_str())
                        && let Ok(g) = tsrs_core::glob::parse(&rp.pattern)
                        && g.match_(relative_path)
                    {
                        return true;
                    }
                }

                false
            }) {
                return true;
            }
        }
        false
    }

    pub(crate) fn client(&self) -> &Arc<ClientMock> {
        &self.client
    }

    #[expect(
        dead_code,
        reason = "Part of the Go project-test helper API; the currently ported cases do not call this accessor."
    )]
    fn to_path(&self, file_name: &str) -> Path {
        tspath::to_path(file_name, &self.current_directory, self.fs.use_case_sensitive_file_names())
    }

    pub(crate) fn fs(&self) -> &Arc<dyn FS> {
        &self.fs
    }

    #[expect(
        dead_code,
        reason = "Part of the Go project-test helper API; the currently ported cases do not call this accessor."
    )]
    fn logs(&self) -> String {
        self.logger.string()
    }
}

pub fn default_session_options() -> SessionOptions {
    SessionOptions {
        current_directory: "/".to_string(),
        default_library_path: bundled::lib_path(),
        typings_location: TEST_TYPINGS_LOCATION.to_string(),
        position_encoding: lsproto::PositionEncodingKind::UTF8,
        watch_enabled: true,
        logging_enabled: true,
        push_diagnostics_enabled: true,
        ..Default::default()
    }
}

// projecttestutil.go:225
pub fn setup(files: &[(&str, &str)]) -> (Arc<Session>, SessionUtils) {
    setup_with_options(files, None)
}

// projecttestutil.go:265
pub fn setup_with_options(
    files: &[(&str, &str)],
    options: Option<SessionOptions>,
) -> (Arc<Session>, SessionUtils) {
    let (init, session_utils) = get_session_init_options(files, options);
    (new_session(&init), session_utils)
}

// projecttestutil.go:285
pub fn get_session_init_options(
    files: &[(&str, &str)],
    options: Option<SessionOptions>,
) -> (SessionInit, SessionUtils) {
    let fs_from_file_map = Arc::new(vfstest::from_map(
        files.iter().map(|(k, v)| match v.strip_prefix("symlink:") {
            Some(target) => (k.to_string(), vfstest::symlink(target)),
            None => (k.to_string(), vfstest::MapFile::from(v.to_string())),
        }),
        false, /*useCaseSensitiveFileNames*/
    ));
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(std::sync::Arc::clone(&fs_from_file_map)));
    let client_mock = Arc::new(ClientMock::default());
    let logger = new_test_logger();
    let session_utils = SessionUtils {
        fs_from_file_map,
        current_directory: "/".to_string(),
        fs: std::sync::Arc::clone(&fs),
        client: std::sync::Arc::clone(&client_mock),
        logger: std::sync::Arc::clone(&logger),
    };

    // Use provided options or create default ones
    let options = options.unwrap_or_else(default_session_options);

    let logger: Arc<dyn Logger> = logger;
    (
        SessionInit {
            background_ctx: Context::background(),
            options: Arc::new(options),
            fs,
            client: Some(client_mock),
            logger: Some(logger),
            npm_executor: None,
            spawner: None,
            content_mapper_logger: None,
            parse_cache: None,
            content_mapped_parse_cache: None,
        },
        session_utils,
    )
}
