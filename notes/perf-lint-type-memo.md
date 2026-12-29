# Lint rules share the types of a file's expressions

Apple M4 (4 performance and 6 efficiency cores), macOS 27, release build (fat LTO, no PGO), warm file cache. Medians of
interleaved runs (5), `04041d98` against this change alone, on one machine; nothing here has been measured on
Linux or with the PGO build.

`get_type_at_location` checks an expression again for every question, and the rules of a file ask about the same ones.
The answers are kept while a file is linted.

| project | all 62 rules: wall | instructions | 23 recommended rules: wall | instructions |
| --- | --- | --- | --- | --- |
| vscode (`src/vs/editor`, `src/vs/base`) | 1.174 -> 1.129 s | 39.5 -> 38.0 G | 0.896 -> 0.911 s | 31.7 -> 31.7 G |
| cal-diy | 0.868 -> 0.863 s | 36.1 -> 35.7 G | 0.725 -> 0.729 s | 29.9 -> 29.8 G |
| supabase-studio | 1.425 -> 1.417 s | 72.9 -> 71.2 G | 1.152 -> 1.157 s | 56.3 -> 56.2 G |
| t3code-server | 1.446 -> 1.409 s | 68.2 -> 65.8 G | 1.378 -> 1.351 s | 55.1 -> 54.7 G |

The gain comes with many rules. With few, the memo costs about what it saves: on 872 files of vscode with one thread, 7
rules took 0.3% more instructions and one rule the same; with the 23 recommended rules wall time rose by up to 2% on
three of the four projects.

The peak footprint is within 0.5%. The diagnostics are identical in every run.
