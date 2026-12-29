# Emit: skip alias marking of settled identifiers

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs (4, after a warm-up), `04041d98` against this change alone, on one machine; nothing here has been measured on
Linux or with the PGO build.

Import elision walks every node of a file to mark the aliases it references. After a check nearly every identifier is
resolved to a symbol that marking leaves alone, which `resolves_to_settled_symbol` finds out before the ancestor searches.

| project (emit) | wall | instructions | peak |
| --- | --- | --- | --- |
| vscode | 2.941 -> 2.810 s | 136.8 -> 130.7 G | 2076 -> 2058 M |
| supabase-studio | 1.640 -> 1.635 s | 61.9 -> 61.6 G | 1246 -> 1242 M |
| mui-docs | 1.623 -> 1.616 s | 61.0 -> 60.9 G | 1019 -> 1016 M |
| t3code-server | 1.526 -> 1.524 s | 62.0 -> 61.9 G | 1206 -> 1201 M |
| cal-diy | 0.946 -> 0.944 s | 41.2 -> 41.2 G | 1089 -> 1091 M |

Only vscode gains clearly. The other catalog projects were not measured this way.

35,773 emitted files of six projects are identical, and so are those of 5,804 runs over TypeScript's own test cases with
declaration emit, `--noCheck`, `isolatedModules`, decorator metadata and `--fast`. The dropped
property lookups can lower the counts of `--extendedDiagnostics` slightly (one type and 12 symbols of 790,200 and 841,063 on
a corpus of TypeScript's test cases).

Not built: overlapping the transform with the check. A `--fast` checker is idle for 2-23 ms at the end of the check on
three of four projects (mui-docs 193 ms), and in default mode the checker that finishes last still has its own files.
