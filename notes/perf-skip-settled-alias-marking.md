# Emit: skip alias marking of settled identifiers

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs (4, after a warm-up), `04041d98` against this change alone, on one machine; nothing here has been measured on
Linux or with the PGO build.

Import elision walks every node of a file to mark the aliases it references. After a check nearly every identifier is
resolved to a symbol that marking leaves alone, which `resolves_to_settled_symbol` finds out before the ancestor searches.

| project (emit) | wall | instructions | peak |
| --- | --- | --- | --- |
| vscode | 3.137 -> 3.062 s | 136.2 -> 130.4 G | 2074 -> 2058 M |
| supabase-studio | 1.640 -> 1.635 s | 61.9 -> 61.6 G | 1246 -> 1242 M |

35,773 emitted files of six projects are identical, and so are those of 5,804 runs over TypeScript's own test cases with
declaration emit, `--noCheck`, `isolatedModules`, decorator metadata and `--fast`. With declaration emit the dropped
property lookups can lower the counts of `--extendedDiagnostics` slightly (one type and 12 symbols of 790,200 and 841,063 on
a corpus of TypeScript's test cases).

Not built: overlapping the transform with the check. A `--fast` checker is idle for 2-23 ms at the end of the check on
three of four projects (mui-docs 193 ms), and in default mode the checker that finishes last still has its own files.
