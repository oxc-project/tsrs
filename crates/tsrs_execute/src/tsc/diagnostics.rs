#![expect(
    clippy::redundant_pub_crate,
    reason = "Only the public API is re-exported; implementation helpers remain crate-private."
)]

use tsrs_ast::Diagnostic;
use tsrs_compiler::diagnosticwriter::{self, FormattingOptions};
use tsrs_core::tspath::ComparePathsOptions;
use tsrs_core::{CompilerOptions, P};

use super::{System, SystemRef};

fn get_format_opts_of_sys(sys: &dyn System) -> FormattingOptions {
    FormattingOptions {
        new_line: "\n".to_string(),
        compare_paths_options: ComparePathsOptions {
            current_directory: sys.get_current_directory().to_string(),
            use_case_sensitive_file_names: sys.fs().use_case_sensitive_file_names(),
        },
    }
}

// Send + Sync: build mode reports from its builder threads (orchestrator.go rangeTasks).
pub type DiagnosticReporter<'db, 'a> = Box<dyn Fn(P<'db, Diagnostic<'db>>) + Send + Sync + 'a>;

// Go `io.Writer` for the reporters: `sys.Writer()` or a build task's output buffer.
pub(crate) type Writer<'a> = std::sync::Arc<dyn Fn(&str) + Send + Sync + 'a>;

impl<'a> SystemRef<'a> {
    pub(crate) fn writer(&self) -> Writer<'a> {
        let sys = self.clone();
        std::sync::Arc::new(move |text| sys.write(text))
    }
}

pub(crate) fn create_diagnostic_reporter<'db: 'a, 'a>(
    sys: &SystemRef<'a>,
    options: Option<&CompilerOptions>,
) -> DiagnosticReporter<'db, 'a> {
    create_diagnostic_reporter_with_writer(sys.clone(), sys.writer(), options)
}

// diagnostics.go:27 CreateDiagnosticReporter(sys, w, locale, options)
pub(crate) fn create_diagnostic_reporter_with_writer<'db: 'a, 'a>(
    sys: SystemRef<'a>,
    w: Writer<'a>,
    options: Option<&CompilerOptions>,
) -> DiagnosticReporter<'db, 'a> {
    if options.is_some_and(|o| o.quiet.is_true()) {
        return Box::new(|_| {});
    }
    if sys.diagnostic_sink().is_some() {
        return Box::new(move |d| sys.diagnostic_sink().expect("missing diagnostic sink")(d));
    }
    let format = new_diagnostic_formatter(&*sys, options);
    Box::new(move |diagnostic| {
        let mut out = Vec::new();
        format(&mut out, diagnostic);
        w(&tsrs_core::utf8::from_utf8_lossy(&out));
    })
}

/// Formats a diagnostic into a buffer, as the reporter of `create_diagnostic_reporter` writes it.
pub(crate) type DiagnosticFormatter<'db, 'a> =
    Box<dyn Fn(&mut Vec<u8>, P<'db, Diagnostic<'db>>) + Send + Sync + 'a>;

/// tsrs-only: the text `create_diagnostic_reporter(sys, options)` writes for each diagnostic.
///
/// `None` when that reporter writes nothing itself (`--quiet`, or a system with a diagnostic sink). Lets the report
/// loop format many diagnostics in parallel and write them in order (`EmitInput::format_diagnostic`).
pub(crate) fn create_diagnostic_formatter<'db, 'a>(
    sys: &'a dyn System,
    options: Option<&CompilerOptions>,
) -> Option<DiagnosticFormatter<'db, 'a>> {
    if options.is_some_and(|o| o.quiet.is_true()) || sys.diagnostic_sink().is_some() {
        return None;
    }
    Some(new_diagnostic_formatter(sys, options))
}

fn new_diagnostic_formatter<'db, 'a>(
    sys: &dyn System,
    options: Option<&CompilerOptions>,
) -> DiagnosticFormatter<'db, 'a> {
    let format_opts = get_format_opts_of_sys(sys);
    if should_be_pretty(sys, options) {
        return Box::new(move |out, diagnostic| {
            diagnosticwriter::format_diagnostic_with_color_and_context(
                out,
                diagnostic,
                &format_opts,
            );
            out.extend_from_slice(format_opts.new_line.as_bytes());
        });
    }
    Box::new(move |out, diagnostic| {
        diagnosticwriter::write_format_diagnostic(out, diagnostic, &format_opts);
    })
}

// diagnostics.go:155
pub(crate) fn create_builder_status_reporter<'db, 'a>(
    sys: SystemRef<'a>,
    w: Writer<'a>,
    options: &CompilerOptions,
    testing: Option<std::sync::Arc<dyn super::CommandLineTesting>>,
) -> DiagnosticReporter<'db, 'a> {
    if options.quiet.is_true() {
        return Box::new(|_| {});
    }

    let format_opts = get_format_opts_of_sys(&*sys);
    let pretty = should_be_pretty(&*sys, Some(options));
    Box::new(move |diagnostic| {
        if let Some(testing) = &testing {
            testing.on_build_status_report_start(&*w);
        }
        let mut out = Vec::new();
        let time = sys.format_time_now();
        if pretty {
            diagnosticwriter::format_diagnostics_status_with_color_and_time(
                &mut out,
                &time,
                diagnostic,
                &format_opts,
            );
        } else {
            diagnosticwriter::format_diagnostics_status_and_time(
                &mut out,
                &time,
                diagnostic,
                &format_opts,
            );
        }
        out.extend_from_slice(format_opts.new_line.as_bytes());
        out.extend_from_slice(format_opts.new_line.as_bytes());
        w(&tsrs_core::utf8::from_utf8_lossy(&out));
        if let Some(testing) = &testing {
            testing.on_build_status_report_end(&*w);
        }
    })
}

// diagnostics.go:168 CreateWatchStatusReporter: clears the screen before a compilation starts, then writes the status
// with its time stamp and a blank line.
pub(crate) fn create_watch_status_reporter<'a>(
    sys: SystemRef<'a>,
    options: &CompilerOptions,
    testing: Option<std::sync::Arc<dyn super::CommandLineTesting>>,
) -> WatchStatusReporter<'a> {
    let format_opts = get_format_opts_of_sys(&*sys);
    let pretty = should_be_pretty(&*sys, Some(options));
    WatchStatusReporter { sys, testing, format_opts, pretty, options: options.clone() }
}

pub(crate) struct WatchStatusReporter<'a> {
    sys: SystemRef<'a>,
    testing: Option<std::sync::Arc<dyn super::CommandLineTesting>>,
    format_opts: FormattingOptions,
    pretty: bool,
    options: CompilerOptions,
}

impl WatchStatusReporter<'_> {
    pub(crate) fn report_error_count(&self, count: usize) {
        if count == 1 {
            self.report(&tsrs_diagnostics::FOUND_1_ERROR_WATCHING_FOR_FILE_CHANGES, &[]);
        } else {
            self.report(&tsrs_diagnostics::FOUND_0_ERRORS_WATCHING_FOR_FILE_CHANGES, &[&count]);
        }
    }

    pub(crate) fn report(
        &self,
        message: &'static tsrs_diagnostics::Message,
        args: &[&dyn std::fmt::Display],
    ) {
        // A watch session can run indefinitely. Only rendered text survives this call.
        let db = tsrs_ast::FileStorage::named(4096, "watch status");
        let diagnostic = tsrs_ast::new_compiler_diagnostic(&db, message, args);
        let Self { sys, testing, format_opts, pretty, options } = self;
        if let Some(testing) = testing {
            testing.on_watch_status_report_start(&|t: &str| sys.write(t));
        }
        let mut out = Vec::new();
        diagnosticwriter::try_clear_screen(&mut out, diagnostic, options);
        let time = sys.format_time_now();
        if *pretty {
            diagnosticwriter::format_diagnostics_status_with_color_and_time(
                &mut out,
                &time,
                diagnostic,
                format_opts,
            );
        } else {
            diagnosticwriter::format_diagnostics_status_and_time(
                &mut out,
                &time,
                diagnostic,
                format_opts,
            );
        }
        out.extend_from_slice(format_opts.new_line.as_bytes());
        out.extend_from_slice(format_opts.new_line.as_bytes());
        sys.write(&tsrs_core::utf8::from_utf8_lossy(&out));
        // The CLI's stdout is block-buffered and a watch session never exits, so each status line (the start and end
        // of every cycle) pushes the cycle's output out.
        sys.flush();
        if let Some(testing) = testing {
            testing.on_watch_status_report_end(&|t: &str| sys.write(t));
        }
    }
}

// diagnostics.go:149
pub(crate) fn quiet_diagnostics_reporter<'db, 'a>() -> DiagnosticsReporter<'db, 'a> {
    Box::new(|_| {})
}

fn default_is_pretty(sys: &dyn System) -> bool {
    if let Some(force_color) = sys.get_environment_variable("FORCE_COLOR") {
        return matches!(force_color.as_str(), "" | "1" | "2" | "3" | "true");
    }
    if sys.get_environment_variable("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if sys.get_environment_variable("TERM").as_deref() == Some("dumb") {
        return false;
    }
    sys.write_output_is_tty()
}

fn should_be_pretty(sys: &dyn System, options: Option<&CompilerOptions>) -> bool {
    match options {
        Some(options) if !options.pretty.is_unknown() => options.pretty.is_true(),
        _ => default_is_pretty(sys),
    }
}

pub type DiagnosticsReporter<'db, 'a> = Box<dyn Fn(&[P<'db, Diagnostic<'db>>]) + Send + Sync + 'a>;

pub(crate) fn error_summary_options(
    sys: &dyn System,
    options: &CompilerOptions,
) -> Option<FormattingOptions> {
    (sys.diagnostic_sink().is_none() && should_be_pretty(sys, Some(options)))
        .then(|| get_format_opts_of_sys(sys))
}

pub(crate) fn create_report_error_summary<'db, 'a>(
    sys: SystemRef<'a>,
    options: &CompilerOptions,
) -> DiagnosticsReporter<'db, 'a> {
    if let Some(format_opts) = error_summary_options(&*sys, options) {
        return Box::new(move |diagnostics| {
            let mut out = Vec::new();
            diagnosticwriter::write_error_summary_text(&mut out, diagnostics, &format_opts);
            sys.write(&tsrs_core::utf8::from_utf8_lossy(&out));
        });
    }
    Box::new(|_| {})
}
