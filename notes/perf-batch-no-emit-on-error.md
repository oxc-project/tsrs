# Incremental emit under `noEmitOnError` in one batch

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs (4, after a warm-up), `04041d98` against this change alone, on one machine; nothing here has been measured on
Linux or with the PGO build.

Incremental emit asked `handle_no_emit_options` file by file under `noEmitOnError`, so one checker worked at a time.
`Program::no_emit_on_error_allows_all` decides for all pending files in one pass over the checkers; if any has an error,
the old path runs. When a file's check reports the program's first global diagnostic, that holds back every file, where
asking file by file could already have emitted some (Go's result depends on scheduling there).

Cold incremental emit:

| project | wall | instructions | peak |
| --- | --- | --- | --- |
| supabase-studio | 2.455 -> 1.689 s | 67.5 -> 65.6 G | 1215 -> 1251 M |
| mui-docs | 2.750 -> 1.840 s | 68.2 -> 62.5 G | 971 -> 1018 M |

The outputs are identical (4,826 and 13,399 files).
