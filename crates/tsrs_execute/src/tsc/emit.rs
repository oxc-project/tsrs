use std::cell::Cell;

use tsrs_compiler::{
    Context, Program, get_diagnostics_of_any_program, sort_and_deduplicate_diagnostics,
};
use tsrs_core::P;
use tsrs_tsoptions::ParsedCommandLine;

use super::{
    CompileAndEmitResult, CompileTimes, DiagnosticFormatter, DiagnosticReporter,
    DiagnosticsReporter, ExitStatus, Statistics, System, statistics_from_program,
};

pub struct EmitInput<'db, 'a> {
    pub(crate) sys: &'a dyn System,
    pub(crate) program: &'a Program<'db>,
    pub(crate) config: P<'db, ParsedCommandLine<'db>>,
    pub(crate) report_diagnostic: &'a DiagnosticReporter<'db, 'a>,
    // tsrs-only: what `report_diagnostic` writes for a diagnostic, when it writes it through `write` (see
    // `create_diagnostic_formatter`); the report loop then formats the diagnostics in parallel (`report_diagnostics`).
    pub(crate) format_diagnostic: Option<&'a DiagnosticFormatter<'db, 'a>>,
    pub(crate) report_error_summary: &'a DiagnosticsReporter<'db, 'a>,
    pub(crate) compile_times: CompileTimes,
    // Go `EmitInput.ProgramLike` when it is an `*incremental.Program`.
    pub(crate) incremental: Option<&'a tsrs_incremental::Program<'db>>,
    // Go `EmitInput.Writer` (nil here means `sys.Writer()`), `EmitInput.WriteFile` and `EmitInput.Testing`.
    pub(crate) writer: Option<&'a (dyn Fn(&str) + 'a)>,
    pub(crate) write_file: Option<tsrs_compiler::WriteFile<'db, 'a>>,
    pub(crate) testing: Option<&'a dyn super::CommandLineTesting>,
    pub(crate) testing_m_times_cache: Option<super::MTimesCache>,
}

impl<'db> EmitInput<'db, '_> {
    fn write(&self, text: &str) {
        match self.writer {
            Some(w) => w(text),
            None => self.sys.write(text),
        }
    }

    /// `report_diagnostic` of each diagnostic, in order, until ctx is cancelled.
    fn report_diagnostics(&self, ctx: &Context, diagnostics: &[P<'db, tsrs_ast::Diagnostic<'db>>]) {
        match self.format_diagnostic {
            Some(format) => tsrs_compiler::diagnosticwriter::format_diagnostics_in_order(
                ctx,
                diagnostics,
                self.program.single_threaded(),
                &**format,
                &mut |out| self.write(&tsrs_core::utf8::from_utf8_lossy(out)),
            ),
            None => {
                for &diagnostic in diagnostics {
                    if ctx.is_canceled() {
                        return;
                    }
                    (self.report_diagnostic)(diagnostic);
                }
            }
        }
    }
}

// emit.go:83
fn cancelled_compilation<'db>(times: CompileTimes) -> CompileAndEmitResult<'db> {
    CompileAndEmitResult {
        diagnostics: Vec::new(),
        emit_skipped: true,
        emitted_files: Vec::new(),
        status: ExitStatus::Cancelled,
        times,
    }
}

pub fn emit_and_report_statistics<'db>(
    ctx: &Context,
    input: &EmitInput<'db, '_>,
) -> (CompileAndEmitResult<'db>, Option<Statistics>) {
    let mut statistics = None;
    let mut result = emit_files_and_report_errors(ctx, input);
    if result.status != ExitStatus::Success {
        // compile exited early
        return (result, None);
    }
    let options = input.config.compiler_options().unwrap();
    if options.diagnostics_enabled() {
        result.times.total_time = input.sys.since_start();
        // Go collects garbage twice here, checking for cancellation after each.
        if ctx.is_canceled() {
            return (cancelled_compilation(input.compile_times.clone()), None);
        }
        let stats = tsrs_core::phases::time(
            input.program.options().diagnostics_enabled(),
            "Statistics",
            || statistics_from_program(input, &result.times),
        );
        if ctx.is_canceled() {
            return (cancelled_compilation(input.compile_times.clone()), None);
        }
        stats.report(&|t: &str| input.write(t), input.testing);
        if tsrs_compiler::Checker::census_enabled() {
            input.program.for_each_checker_parallel(|_, c| c.census_collect());
            tsrs_compiler::Checker::census_write_report();
        }
        statistics = Some(stats);
    }

    if result.emit_skipped && !result.diagnostics.is_empty() {
        result.status = ExitStatus::DiagnosticsPresentOutputsSkipped;
    } else if !result.diagnostics.is_empty() {
        result.status = ExitStatus::DiagnosticsPresentOutputsGenerated;
    }
    (result, statistics)
}

pub fn emit_files_and_report_errors<'db>(
    ctx: &Context,
    input: &EmitInput<'db, '_>,
) -> CompileAndEmitResult<'db> {
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }
    if let Some(incremental) = input.incremental {
        return emit_files_and_report_errors_incremental(ctx, input, incremental);
    }
    let mut times = input.compile_times.clone();
    let bind_time = Cell::new(times.bind_time);
    let check_time = Cell::new(times.check_time);
    let program = input.program;

    let mut all_diagnostics = get_diagnostics_of_any_program(
        ctx,
        program,
        None,
        false,
        &mut |ctx, file| {
            // Options diagnostics include global diagnostics (even though we collect them separately),
            // and global diagnostics create checkers, which then bind all of the files. Do this binding
            // early so we can track the time.
            let bind_start = super::DiagnosticTimer::new(
                input.sys,
                input.program.options().diagnostics_enabled(),
            );
            // This call requests all files and discards the bind diagnostics.
            // Semantic checking will read them from the bound files.
            debug_assert!(file.is_none());
            program.bind_source_files_ctx(ctx);
            bind_time.set(bind_start.elapsed());
            Vec::new()
        },
        &mut |ctx, file| {
            let check_start = super::DiagnosticTimer::new(
                input.sys,
                input.program.options().diagnostics_enabled(),
            );
            let diags = program.get_semantic_diagnostics(ctx, file);
            check_time.set(check_start.elapsed());
            diags
        },
    );
    times.bind_time = bind_time.get();
    times.check_time = check_time.get();
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }

    // emit.go:137
    let mut emit_result =
        Some(tsrs_compiler::EmitResult { emit_skipped: true, ..Default::default() });
    if !program.options().list_files_only.is_true() {
        let emit_start =
            super::DiagnosticTimer::new(input.sys, input.program.options().diagnostics_enabled());
        emit_result =
            tsrs_core::phases::time(input.program.options().diagnostics_enabled(), "Emit", || {
                program.emit_with_map_data(
                    ctx,
                    &tsrs_compiler::EmitOptions {
                        write_file: input.write_file,
                        ..Default::default()
                    },
                    input.testing.is_some(), // on_emitted_files receives the full result
                )
            });
        times.emit_time += emit_start.elapsed();
    }
    let Some(emit_result) = emit_result.filter(|_| !ctx.is_canceled()) else {
        return cancelled_compilation(input.compile_times.clone());
    };
    let emit_skipped = emit_result.emit_skipped;
    all_diagnostics.extend(emit_result.diagnostics.iter().copied());
    if let Some(testing) = input.testing {
        testing.on_emitted_files(Some(&emit_result), input.testing_m_times_cache.as_ref());
    }

    let all_diagnostics = tsrs_core::phases::time(
        input.program.options().diagnostics_enabled(),
        "Diagnostics: sort",
        || sort_and_deduplicate_diagnostics(&all_diagnostics),
    );
    tsrs_core::phases::time(
        input.program.options().diagnostics_enabled(),
        "Diagnostics: report",
        || input.report_diagnostics(ctx, &all_diagnostics),
    );
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }

    tsrs_core::phases::time(input.program.options().diagnostics_enabled(), "List files", || {
        list_files(ctx, input, &emit_result);
    });
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }

    tsrs_core::phases::time(input.program.options().diagnostics_enabled(), "Error summary", || {
        (input.report_error_summary)(&all_diagnostics);
    });
    let emitted_files = emit_result.emitted_files.clone();
    CompileAndEmitResult {
        diagnostics: all_diagnostics,
        emit_skipped,
        emitted_files,
        status: ExitStatus::Success,
        times,
    }
}

// emit.go:178
fn list_files<'db>(
    ctx: &Context,
    input: &EmitInput<'db, '_>,
    emit_result: &tsrs_compiler::EmitResult<'db>,
) {
    if let Some(testing) = input.testing {
        testing.on_list_files_start(&|t: &str| input.write(t));
    }
    list_files_worker(ctx, input, emit_result);
    if let Some(testing) = input.testing {
        testing.on_list_files_end(&|t: &str| input.write(t));
    }
}

// Each line is written as Go's `fmt.Fprintln` writes it, and each listing stops before the next line once ctx is
// cancelled, so a writer that cancels the command sees no later line.
fn list_files_worker<'db>(
    ctx: &Context,
    input: &EmitInput<'db, '_>,
    emit_result: &tsrs_compiler::EmitResult<'db>,
) {
    let options = input.program.options();
    if options.list_emitted_files.is_true() {
        for file in &emit_result.emitted_files {
            if ctx.is_canceled() {
                return;
            }
            input.write(&format!(
                "TSFILE: {}\n",
                tsrs_core::tspath::get_normalized_absolute_path(
                    file,
                    input.program.get_current_directory(),
                )
            ));
        }
    }
    if options.explain_files.is_true() {
        let mut lines = LineWriter { input, line: Vec::new() };
        input.program.explain_files(ctx, &mut lines);
        lines.write_line();
    } else if options.list_files.is_true() || options.list_files_only.is_true() {
        for file in input.program.get_source_files() {
            if ctx.is_canceled() {
                return;
            }
            input.write(&format!("{}\n", file.file_name()));
        }
    }
}

// The input's writer one line at a time: `explain_files` writes a line in several pieces.
struct LineWriter<'db, 'a, 'b> {
    input: &'a EmitInput<'db, 'b>,
    line: Vec<u8>,
}

impl LineWriter<'_, '_, '_> {
    fn write_line(&mut self) {
        if !self.line.is_empty() {
            self.input.write(&tsrs_core::utf8::from_utf8_lossy(&self.line));
            self.line.clear();
        }
    }
}

impl std::io::Write for LineWriter<'_, '_, '_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut rest = buf;
        while let Some(end) = rest.iter().position(|&b| b == b'\n') {
            self.line.extend_from_slice(&rest[..=end]);
            self.write_line();
            rest = &rest[end + 1..];
        }
        self.line.extend_from_slice(rest);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// emit.go:72 EmitFilesAndReportErrors with an incremental program as the ProgramLike.
fn emit_files_and_report_errors_incremental<'db>(
    ctx: &Context,
    input: &EmitInput<'db, '_>,
    program_like: &tsrs_incremental::Program<'db>,
) -> CompileAndEmitResult<'db> {
    use tsrs_incremental::emit::{
        EmitOptions, EmitResult, ProgramLike,
        get_diagnostics_of_any_program as get_diagnostics_of_any_program_like,
    };

    let mut times = input.compile_times.clone();
    let bind_time = Cell::new(times.bind_time);
    let check_time = Cell::new(times.check_time);
    let emit_time = Cell::new(times.emit_time);

    let mut all_diagnostics = get_diagnostics_of_any_program_like(
        ctx,
        program_like,
        None,
        false,
        &mut |ctx, file| {
            // Options diagnostics include global diagnostics (even though we collect them separately),
            // and global diagnostics create checkers, which then bind all of the files. Do this binding
            // early so we can track the time.
            let bind_start = super::DiagnosticTimer::new(
                input.sys,
                input.program.options().diagnostics_enabled(),
            );
            let diags = program_like.get_bind_diagnostics(ctx, file);
            bind_time.set(bind_start.elapsed());
            diags
        },
        &mut |ctx, file| {
            let check_start = super::DiagnosticTimer::new(
                input.sys,
                input.program.options().diagnostics_enabled(),
            );
            let diags = program_like.get_semantic_diagnostics(ctx, file);
            check_time.set(check_start.elapsed());
            let nested_emit_time = program_like.take_nested_emit_time();
            if nested_emit_time > check_time.get() {
                check_time.set(std::time::Duration::ZERO);
            } else {
                check_time.set(check_time.get().checked_sub(nested_emit_time).unwrap());
            }
            emit_time.set(emit_time.get() + nested_emit_time);
            diags
        },
    );
    times.bind_time = bind_time.get();
    times.check_time = check_time.get();
    times.emit_time = emit_time.get();
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }

    let mut emit_result = Some(EmitResult { emit_skipped: true, ..Default::default() });
    if !program_like.options().list_files_only.is_true() {
        let emit_start =
            super::DiagnosticTimer::new(input.sys, input.program.options().diagnostics_enabled());
        emit_result = program_like
            .emit(ctx, EmitOptions { write_file: input.write_file, ..Default::default() });
        times.emit_time += emit_start.elapsed();
    }
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }
    if let Some(emit_result) = &emit_result {
        all_diagnostics.extend(emit_result.diagnostics.iter().copied());
    }
    if let Some(testing) = input.testing {
        testing.on_emitted_files(emit_result.as_ref(), input.testing_m_times_cache.as_ref());
    }

    let all_diagnostics = sort_and_deduplicate_diagnostics(&all_diagnostics);
    input.report_diagnostics(ctx, &all_diagnostics);
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }

    list_files(ctx, input, &emit_result.clone().unwrap_or_default());
    if ctx.is_canceled() {
        return cancelled_compilation(input.compile_times.clone());
    }

    (input.report_error_summary)(&all_diagnostics);
    let emitted_files = emit_result.as_ref().map_or_default(|r| r.emitted_files.clone());
    let emit_skipped = emit_result.is_some_and(|r| r.emit_skipped);
    CompileAndEmitResult {
        diagnostics: all_diagnostics,
        emit_skipped,
        emitted_files,
        status: ExitStatus::Success,
        times,
    }
}
