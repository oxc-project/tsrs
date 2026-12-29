# Incremental emit under `noEmitOnError` in one batch

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs after a warm-up. The runs compared `04041d98` with a branch that held this change and several others
(`perf/nine-findings`), on one machine; nothing here has been measured on Linux or with the PGO build.

Incremental emit asked `handle_no_emit_options` file by file under `noEmitOnError`, so one checker worked at a time.
`Program::no_emit_on_error_allows_all` decides for all pending files in one pass over the checkers; if any has an error,
the old path runs.

Cold incremental emit: supabase-studio 2.45 -> 1.78 s (peak +3%), mui-docs 2.72 -> 1.79 s (peak +5%). The outputs are
identical (4,826 and 13,399 files).
