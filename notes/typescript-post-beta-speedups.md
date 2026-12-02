# TypeScript speed-ups merged after the pinned commit

tsrs pins microsoft/TypeScript at `0b0aeb31e416c280bcbef7d7734aa21e7d999cdd` (7.1.0-dev.20261030.1). These entries
take four upstream checker speed-ups merged after that commit ahead of the next pin move, because none of them changes
diagnostics or the `--extendedDiagnostics` Types, Instantiations and Symbols counts on any benchmark catalog project.
Each has one corresponding tsrs commit with an `Upstream-Commit` trailer, in upstream order, so the pin move can skip
it. The pin itself, `ts-ref` and the Cargo metadata do not change. Entry 1's numbers, the regression fixture's
expected output and the conformance counts are from this pin; the other catalog numbers were measured on the earlier
`v7.1-beta` pin (`3e9236361fa97a9e6c685f4833ac457ae2d8c50a`).

Upstream `5a757e98d3c7ca56ab2f520daf237d4892da0271` (microsoft/TypeScript#65664, cache the constraint of generic
indexed access types) was tried on the `v7.1-beta` pin and left for the pin move. Diagnostics stayed byte-identical, but repeated constraint
requests stop redoing their instantiations, so Instantiations fell on 15 of the 22 catalog projects (by up to 14,018,
supabase-studio) and Types on 3 (by up to 518, next-packages-next). Those counts drive the TS2589 instantiation
budget, so the cache has to land together with the pinned compiler that has it.

## 1. `3ed3a7d933` — Share complete union and intersection property cache entries

Upstream `3ed3a7d93320764f6bfe11d6e689d14cb73c8493` (microsoft/TypeScript#64789) stops copying complete
(non-partial) properties from the non-augmented union/intersection property cache into the augmented one. An
augmented lookup that misses its own cache reads a complete entry from the non-augmented cache instead, and neither
cache is allocated before something is stored in it.

tsrs already did this, but only with lazy members on (`--fast` or `--lazyMembers`), as candidate L6 of
[mem-lazy.md](mem-lazy.md). Every lazy-member candidate takes effect only under the lazy-members switch, so that the
default mode stays the pinned Go code; nothing about L6 itself needed the gate. Only `getUnionOrIntersectionProperty`
reads the two caches, the old and new code return the same symbol for every order of lookups, and L6 left every
conformance result byte-identical when it landed. Now that upstream does the same, `get_union_or_intersection_property`
is the port of the new Go function in every mode, and `TSRS_LAZY_PROP_CACHE` and its two lazy-member counters are
gone.

Release builds on an m8g.4xlarge, main against this commit alone, default mode, all 22 catalog projects: output is
byte-identical with 1 and 4 checkers, and so are the `--extendedDiagnostics` Types, Instantiations and Symbols.
The default mode no longer allocates a cache map for lookups that store nothing, or copies each complete entry into
a second map:

| metric | geomean | range |
| --- | ---: | ---: |
| instructions, single-threaded | -0.49% | -2.57% (mui-docs) to -0.03% |
| peak RSS, single-threaded (median of 3) | -1.06% | -5.56% (mui-docs) to +0.31% |
| peak RSS, default checkers (median of 4 pairs) | -1.04% | -7.05% (mui-docs) to +1.64% (Compiler, 77 MiB) |
| wall, default checkers (4 pairs) | -0.45% | -3.43% ±0.72% (mui-docs) to +0.68% ±0.37% |

Instructions fell on all 22 projects. The catalog-wide wall change is within this setup's noise; mui-docs (-3.4%) and
cal-diy (-1.2% ±0.3%) are not.
