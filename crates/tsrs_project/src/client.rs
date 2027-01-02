use std::fmt::Display;

use tsrs_core::context::{Context, Locale};
use tsrs_diagnostics::Message;
use tsrs_lsproto as lsproto;

use crate::watch::WatcherID;

// client.go:11
// Go's variadic `args ...any` message arguments are `&[&dyn Display]` (as in diagnostics formatting); Go `error`
// results are `lsproto::Error`.
pub trait Client: Send + Sync {
    fn watch_files(
        &self,
        ctx: &Context,
        id: WatcherID,
        watchers: Vec<lsproto::FileSystemWatcher>,
    ) -> Result<(), lsproto::Error>;
    fn unwatch_files(&self, ctx: &Context, id: WatcherID) -> Result<(), lsproto::Error>;
    fn register_content_mapper_selectors(
        &self,
        ctx: &Context,
        selectors: Vec<ContentMapperSelector>,
    ) -> Result<(), lsproto::Error>;
    fn refresh_diagnostics(&self, ctx: &Context) -> Result<(), lsproto::Error>;
    fn publish_diagnostics(
        &self,
        ctx: &Context,
        params: lsproto::PublishDiagnosticsParams,
    ) -> Result<(), lsproto::Error>;
    fn refresh_inlay_hints(&self, ctx: &Context) -> Result<(), lsproto::Error>;
    fn refresh_code_lens(&self, ctx: &Context) -> Result<(), lsproto::Error>;
    fn progress_start(&self, message: &'static Message, args: &[&dyn Display]);
    fn progress_finish(&self, message: &'static Message, args: &[&dyn Display]);
    fn send_telemetry(
        &self,
        ctx: &Context,
        telemetry: lsproto::TelemetryEvent,
    ) -> Result<(), lsproto::Error>;
    fn is_active(&self) -> bool;
    // SetLocale updates the locale used for diagnostic messages.
    fn set_locale(&self, locale: &str);
    // GetLocale returns the current display locale for diagnostic messages.
    fn get_locale(&self) -> Locale;
}

// client.go:31 (Go's `compareContentMapperSelectors` is the derived `Ord`: base, then pattern, then extension.)
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentMapperSelector {
    pub base: String, // Empty for workspace-independent patterns.
    pub pattern: String,
    pub extension: String, // Used for conservative file-operation filters.
}

// client.go:37
pub fn content_mapper_extension_pattern(extension: &str) -> String {
    format!("**/*{extension}")
}
