# Emit: skip alias marking of settled identifiers

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs after a warm-up. The runs compared `04041d98` with a branch that held this change and several others
(`perf/nine-findings`), on one machine; nothing here has been measured on Linux or with the PGO build.

Import elision walks every node of a file to mark the aliases it references. After a check nearly every identifier is
resolved to a symbol that marking leaves alone, which `resolves_to_settled_symbol` finds out before the ancestor searches.

vscode emit 3.26 -> 3.10 s, 136.1 -> 130.2 G instructions (-4.3%); supabase-studio unchanged (61.9 -> 61.7 G). 35,773
emitted files of six projects are identical.

Not built: overlapping the transform with the check. A `--fast` checker is idle for 2-23 ms at the end of the check on
three of four projects (mui-docs 193 ms), and in default mode the checker that finishes last still has its own files.
