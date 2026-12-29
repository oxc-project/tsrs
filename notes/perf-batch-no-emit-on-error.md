# Incremental emit under `noEmitOnError` in one batch

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs (4, after a warm-up), `04041d98` against this change alone, on one machine; nothing here has been measured on
Linux or with the PGO build.

Incremental emit asked `handle_no_emit_options` file by file under `noEmitOnError`, so one checker worked at a time.
`Program::no_emit_on_error_allows_all` decides for all pending files in two passes over the checkers, semantic diagnostics
first and declaration diagnostics second, with a look at the global ones after the first, as Go orders them for one
file; if any file has an error, the old path runs.

Where one file is the first to need a missing global type, Go emits whichever files asked before it was reported. Here
no file is emitted if a semantic check reports it, and every file if only a declaration transform does
(`missing_global_types` in the CLI tests); asking file by file emitted some of them.

Cold incremental emit:

| project | wall | instructions | peak |
| --- | --- | --- | --- |
| supabase-studio | 2.455 -> 1.689 s | 67.5 -> 65.6 G | 1215 -> 1251 M |
| mui-docs | 2.750 -> 1.840 s | 68.2 -> 62.5 G | 971 -> 1018 M |

More memory is the price of checking and emitting in parallel. The numbers are from the version with one pass; the two
passes take the same instructions (65.7 and 62.5 G against 65.7 and 62.5 G in a direct comparison). The outputs are
identical (4,826 and 13,399 files).
