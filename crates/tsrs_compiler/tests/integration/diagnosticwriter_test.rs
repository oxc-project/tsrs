// tsrs-only (diagnosticwriter.rs `format_diagnostics_in_order`): once the context is cancelled no further diagnostic is
// formatted or written. Go checks the context before reporting each diagnostic.

use std::sync::atomic::{AtomicUsize, Ordering};

use tsrs_ast::new_compiler_diagnostic;
use tsrs_compiler::Context;
use tsrs_compiler::diagnosticwriter::format_diagnostics_in_order;
use tsrs_diagnostics as diagnostics;

// A writer that cancels at its first write must see one diagnostic, and with the parallel path a chunk that had not
// started (the second) is never formatted. With the context cancelled before the call, nothing is formatted.
#[test]
fn formatting_stops_once_the_writer_cancels() {
    for (count, single_threaded) in [(5, true), (2048 + 5, false)] {
        let list: Vec<_> = (0..count)
            .map(|i| new_compiler_diagnostic(&diagnostics::FILE_0_NOT_FOUND, &[&i]))
            .collect();
        let (ctx, cancel) = Context::default().with_cancel();
        let formatted = AtomicUsize::new(0);
        let mut writes = 0;
        format_diagnostics_in_order(
            &ctx,
            &list,
            single_threaded,
            &|out, _| {
                formatted.fetch_add(1, Ordering::SeqCst);
                out.push(b'.');
            },
            &mut |_| {
                writes += 1;
                cancel.call();
            },
        );
        assert_eq!(writes, 1, "{count} diagnostics");
        let formatted = formatted.load(Ordering::SeqCst);
        if single_threaded {
            assert_eq!(formatted, 1, "formatted after cancellation");
        } else {
            assert!(formatted <= 2048, "formatted {formatted} of {count} after cancellation");
        }

        let (ctx, cancel) = Context::default().with_cancel();
        cancel.call();
        let formatted = AtomicUsize::new(0);
        let mut writes = 0;
        format_diagnostics_in_order(
            &ctx,
            &list,
            single_threaded,
            &|_, _| {
                formatted.fetch_add(1, Ordering::SeqCst);
            },
            &mut |_| writes += 1,
        );
        assert_eq!((formatted.load(Ordering::SeqCst), writes), (0, 0), "{count} diagnostics");
    }
}
