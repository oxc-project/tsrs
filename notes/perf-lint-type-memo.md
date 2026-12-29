# Lint rules share the types of a file's expressions

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs after a warm-up. The runs compared `04041d98` with a branch that held this change and several others
(`perf/nine-findings`), on one machine; nothing here has been measured on Linux or with the PGO build.

`get_type_at_location` checks an expression again for every question, and the rules of a file ask about the same ones.
The answers are kept while a file is linted.

All 62 rules: -0.8% to -4.2% instructions, wall -4% to +1%. 23 recommended rules: at most -0.4%. The diagnostics are
identical on vscode (two directories), cal-diy, supabase-studio and t3code-server.
