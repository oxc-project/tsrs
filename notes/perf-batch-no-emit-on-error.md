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
| supabase-studio | 2.243 -> 1.551 s | 68.0 -> 66.0 G | 1216 -> 1252 M |
| mui-docs | 2.665 -> 1.649 s | 68.7 -> 62.9 G | 968 -> 1019 M |
| cal-diy (has errors, emits nothing) | 0.955 -> 0.956 s | 40.7 -> 40.8 G | 1089 -> 1087 M |
| t3code-server (has errors, emits nothing) | 1.421 -> 1.426 s | 55.2 -> 55.2 G | 1171 -> 1173 M |

More memory is the price of checking and emitting in parallel. The other catalog projects were not measured. The outputs
of the first two are identical (4,826 and 13,399 files).
