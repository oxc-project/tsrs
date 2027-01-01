# One `lstat` per real path on macOS

Measured 2026-12-26 against `91359a19` on a 10-core Apple M4 (macOS). Goal: less wall time before checking starts.

Module resolution asks for the real path of what it finds in `node_modules`. On macOS that is `walk_symlinks`, Go's
`filepath.EvalSymlinks`, with one `lstat` per path component: about a dozen for each file of a package, nearly all for the same
directories. notes/perf-dev-loop.md counted 150k of them on the 38k-file codebase and left a cache as "small and exact, not
done".

`cachedvfs` now resolves a path from its directory's real path, which it caches like any other: `FS::realpath_in` asks the
system whether the name is a link. If not, it is where its directory is. A link, a missing file and a path with `.`, `..` or
empty components still take the whole walk. Linux (`canonicalize`, one call) and Windows (`listingvfs`) are unchanged.

## Numbers

Fat-LTO release builds with the same settings, interleaved pairs after a warm-up, default checkers.

| load (`--listFilesOnly`), 13 pairs | base | new | median paired change | pairs faster |
| --- | ---: | ---: | ---: | ---: |
| sentry | 326.6 ms | 307.6 ms | -5.9% | 13 |
| t3code-server | 97.7 ms | 91.9 ms | -4.7% | 10 |
| cal-diy | 165.9 ms | 160.6 ms | -3.5% | 11 |
| nuxt | 83.3 ms | 81.4 ms | -2.5% | 9 |
| opencode-core | 65.9 ms | 64.2 ms | -2.1% | 11 |

The other 17 catalog projects are within -1.3% to +0.9%, except Compiler (+2.1%, 0.4 ms, 5 of 13 pairs faster).

| full check, 21 pairs | change | pairs faster | instructions, one thread | peak RSS |
| --- | ---: | ---: | ---: | ---: |
| sentry | -0.8% | 16 | -1.51% | +0.15% |
| nuxt | -0.6% | 15 | -1.02% | +0.41% |
| cal-diy | -0.1% | 13 | -1.12% | +0.07% |

vscode, which has few links, is unchanged (-0.01% instructions).

## Checks

- `cachedvfs` and the plain file system give the same real path for 750,000 paths in the `node_modules` trees of sentry, cal-diy,
  mui-docs, nuxt and lobehub, 522,000 of them behind links. `real_paths_by_directory_are_the_file_systems` covers relative,
  absolute, dangling and looping links.
- Output is byte-identical on all 22 projects, for the full check and for `--listFilesOnly --explainFiles`.
