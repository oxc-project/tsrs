# TypeScript speed-ups ported ahead of the pin move

These entries took four upstream checker speed-ups merged after `0b0aeb31e416c280bcbef7d7734aa21e7d999cdd`
(7.1.0-dev.20261030.1), the pinned commit at the time, ahead of the next pin move, because none of them changes
diagnostics or the `--extendedDiagnostics` Types, Instantiations and Symbols counts on any benchmark catalog project.
Each has one corresponding tsrs commit with an `Upstream-Commit` trailer, in upstream order, so the pin move can skip
it. They did not change the pin, `ts-ref` or the Cargo metadata. Entry 1's numbers and the conformance counts are from
that pin; the other catalog numbers were measured on the earlier `v7.1-beta` pin
(`3e9236361fa97a9e6c685f4833ac457ae2d8c50a`).

The pin has since moved to `042e0fb9574980bd67964165df295e629f834fe3` (7.1.0-dev.20261103.1), which includes entries 1
and 2; the catch-up records them as evidence-only entries 39 and 53 of
[typescript-7.1-nightly-ports.md](typescript-7.1-nightly-ports.md). The published 7.1.0-dev.20261103.1 compiler prints
the regression fixture's `expected.txt` unchanged, and it finishes the full 40-level file (0.3 s) with the three
errors the `shared_interface_base_types` test expects. Entries 3 and 4 are still ahead of the pin.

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

## 2. `6f5304d893` — Avoid exponential base type search in `hasBaseType`

Upstream `6f5304d8936229bfdb4fcddfa41cff400fb741ee` (microsoft/TypeScript#64737) gives `hasBaseType` a visited set:
a class or interface with two or more base types, and an intersection, is searched once. Without it, a diamond chain
(`I(n)` extends `A(n)` and `B(n)`, both extending `I(n-1)`) reaches the root through 2^n paths, and the circularity
check in `resolveBaseTypesOfInterface` walks all of them for every interface. The Rust `has_base_type` takes the
same set (`collections::Set`, which allocates on the first insert, so single inheritance allocates nothing).

Upstream's test, `sharedInterfaceBaseTypes.ts`, has 40 levels through interfaces and through intersections, then
three real cycles. The October 30 Go compiler does not finish it, so `testdata/regressions/shared-interface-base-types`
is the same file with both chains cut to 22 levels, and its `expected.txt` is the pinned compiler's output for that
file. The 22-level file does not catch the slowdown (the old code checks it in about a second), so the full 40-level
file is `testdata/slow-checks/shared-interface-base-types`, checked by the `tsrs_cli` integration test
`shared_interface_base_types`: it fails if tsrs takes more than 60 s, and expects upstream's baseline for the file at
this commit (the same three TS2310 errors, at lines 304 to 306).

Release builds on an m8g.4xlarge, single-threaded CPU seconds before and after: the diamond chain at 20, 24, 26 and
28 levels took 0.27, 3.1, 12.3 and 48.4 s and now takes 0.08 to 0.10 s; the 40-level file did not finish in 120 s
and now takes 0.14 s. The conformance case `intersectionConstructorReductionCrash` (mixin classes whose interfaces
extend every earlier mixin) has the same shape: it took 12.5 s and hit the test runner's 20 s timeout in the full
suite, and now takes 0.08 s and passes (13,733 passing instead of 13,732 at this pin). On the benchmark catalog, which has no
such chain, instructions moved +0.004% (geomean; -0.008% to +0.036%).

## 3. `7d744e3caf` — Return freshly cached post-super flow results

Upstream `7d744e3caf0685b4e9bbd118ecb23108114507e8` (microsoft/TypeScript#65471) adds the missing `return postSuper`
after `isPostSuperFlowNodeWorker` computes and caches the result for a shared flow node. Without it the loop walked
the same node's antecedents a second time and returned the same answer, so repeated shared nodes in a derived
constructor (one `super()` check per `this` access) could multiply the walk. `flow.rs` had the same pre-fix code
and gets the same one-line change; the function only reads flow nodes, so no diagnostic or count can change. On the
benchmark catalog instructions moved +0.003% (geomean; -0.014% to +0.051%).

## 4. `1ce7a284ac` — Speed up property and index signature lookups

Upstream `1ce7a284acef906d01e3be87b5cfe0ddddb2a207` (microsoft/TypeScript#65043) is a set of fast paths. tsrs already
had all but one, in its own form:

| Upstream change | tsrs |
| --- | --- |
| `getValueMemberOfResolvedObjectType` in `createUnionOrIntersectionProperty` | `try_resolved_property` (`checker_09.rs`), which also skips the global augment types by name filter |
| `getApplicableIndexInfoForName` returns before making the name's literal type when there are no index signatures | same early return |
| `findApplicableIndexInfo` allocates nothing when at most one signature applies, and otherwise one slice of the applicable value types | two four-entry `SmallVec`s, the applicable signatures and then their value types: no allocation with up to four applicable signatures, but with five or more both spill to the heap, where upstream allocates once |
| `getApparentType`, `getReducedType`, `getReducedApparentType` fast paths for plain object types | inline fast paths |
| `getTypeOfPropertyOfContextualTypeEx` without a closure allocation for a non-union | Rust closures do not allocate |
| `getTypeFromIndexInfosOfContextualType` returns before making the literal type | same early return |
| `resolveAnonymousTypeMembers` clones a class's static members only when a base static member is inherited (`isInheritedMember`) | missing: ported here |

A class whose base constructor is an object type cloned its exports table and set its members a second time even
when every base static property was shadowed (every class has `prototype`, so a base without static members of its
own inherits nothing). Now the clone, the added members and the second `set_structured_type_members` happen only
from the first base property `is_inherited_member` accepts. The members a type ends up with are the same symbols in
the same order.

Upstream also makes `addInheritedMembers` call `isInheritedMember`. tsrs keeps that test inline: the call cost
+0.08% instructions across the catalog (+0.17% on mui-docs; this loop runs for every class and interface with base
types), with or without `#[inline]`, while the version without it measured +0.003% (release builds, single-threaded,
all 22 projects).

The clone it skips is not measurable on the catalog: instructions +0.003% (geomean; -0.012% to +0.036%) and
single-threaded peak RSS +0.01% (-0.36% to +0.30%, within the run-to-run spread).

Entry 191 of [typescript-7.1-nightly-ports.md](typescript-7.1-nightly-ports.md) compares each hunk with this code again
at the pin move and ports the rest in Go's form: the union and intersection property loop looks up a value member on
the constituent before it takes the apparent type, `findApplicableIndexInfo` and `getApplicableIndexInfoForName` follow
Go's code, `getTypeOfPropertyOfContextualTypeEx` handles a non-union directly, and `getReducedApparentType` tests the
object flag as Go does. `addInheritedMembers` keeps its inline test.
