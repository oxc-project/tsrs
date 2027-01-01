# Instantiation count parity with tsgo (issue #1272)

After #1236, default mode's `Instantiations` counter still differed from the published tsgo on a few catalog
projects (`notes/typescript-7.1-nightly-ports.md`, the batch 2 rebase): single-threaded, nuxt +693, mikro-orm +4,893,
mui-docs +226, typeorm -212, sentry -7, lobehub -25 and a few others within 10. Every instantiation counts toward the
5,000,000 TS2589 budget of the statement being checked, so a statement near the limit could get another answer.

## Method

Both compilers were made to log, for each counted instantiation, the node it is charged to (`currentNode`, the node
whose budget it uses), as runs of `<file>:<pos>:<kind>\t<count>`. On request they also logged each instantiation of
one node with the instantiated type and the call chain. Go was built from `ts-ref` with `go build -overlay` (a new
file in `internal/checker` plus one line after `c.instantiationCount++` and a flush in `Program.InstantiationCount`),
tsrs with a module in `tsrs_checker` and one line after `self.instantiation_count += 1`. Comparing the two logs per
node gives the statements that differ; comparing the detailed logs of one of them, with the call chains, gives the
function where tsrs takes another path. Neither change was committed.

## The three causes

1. `is_const_type_variable` answered false for a type whose `couldContainTypeVariables` was already computed false.
   Go walks it anyway: for a mapped type `getHomomorphicTypeVariable` computes the constraint of its type parameter,
   which instantiates `keyof E`. typeorm's `relations: { post: true }` options did this for every literal. The
   shortcut now applies only with `--fast`. Fixture: `testdata/instantiation-budget/const-type-variable`.
2. `get_type_of_property_of_contextual_type_worker` found an intersection's index-info candidates with a second walk
   over its members, which asked `is_generic_mapped_type` again for each. Each answer instantiates the member's `as`
   clause with a fresh mapper, so the second walk counted again (nuxt's Vue component props, mui-docs' styled
   components). It now collects the candidates in its first walk, as Go does. Fixture:
   `testdata/instantiation-budget/contextual-index-signature`.
3. The deeply-nested test kept, per intersection, the recursion identities of all its members, computed on first use.
   Go's `hasMatchingRecursionIdentity` stops at the first member that matches, and the identity of an instantiated
   mapped member instantiates its modifiers type, so tsrs instantiated members Go never reached (sentry, through
   `Omit<…> & Partial<Pick<…>>` options). The cache now computes them in Go's order and only as far as a test needs.
   Fixture: `testdata/instantiation-budget/intersection-recursion-identity`.

With the three changes, release builds count the same Instantiations as `typescript@7.1.1-rc` on all 22 catalog
projects with one checker and with four, and the traces match node for node on nuxt, mikro-orm, mui-docs, typeorm and
sentry. `crates/tsrs_cli/tests/integration/instantiation_count.rs` checks each fixture's count against tsgo's.
