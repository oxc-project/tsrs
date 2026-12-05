# Base-type loops

One project per way of making two interfaces (or a class and an interface) extend each other in a loop. TypeScript
breaks such a loop at whichever member a checker resolves first: that member drops its base in the loop. In each
project `enter-b.ts` reads `B`'s inherited `a` and `enter-a.ts` reads `A`'s inherited `b`, so which TS2339s print
depends on the order in which files are checked, and tsgo's output on most projects depends on its checker count. On
the last five tsgo always enters the loop at the same member, and it is not the one declared first.

`go.txt` is what tsgo 7.1.1-rc prints for `-p . --pretty false` with each setting, followed by `exit <status>`.
`crates/tsrs_cli/tests/integration/base_type_cycle_go_order.rs` checks that `tsrs --fast` prints the same at every
setting (`--fast` finds the loop before checking and checks the program the way default mode does,
`crates/tsrs_checker/src/cyclescan.rs`), and that with the scan off it does not, so each project has a loop the scan
must find.

| Project | The loop goes through |
| --- | --- |
| `plain` | `interface A extends B` and `interface B extends A` in two global declaration files |
| `qualified-names` | namespaces: `N1.A extends N2.Inner.B` (as bun-types and `@types/node` declare `NodeJS.ProcessEnv`) |
| `import-alias` | `import type` between two modules |
| `namespace-import` | `import * as m` and a qualified name |
| `export-equals` | `import X = require()` and `export =` |
| `declare-global` | `declare global` blocks of two modules |
| `ambient-module` | `declare module "m-a"` and `declare module "m-b"` |
| `module-augmentation` | `declare module "./a"` adding `extends B` to `A` |
| `merged-declarations` | a second declaration of `A` that adds `extends B` |
| `type-alias` | `type BAlias = B` |
| `alias-type-argument` | `type Id<T> = T` and `extends Id<B>` |
| `alias-nested-type-argument` | `type Wrap<T> = Id<T> & {}` and `extends Wrap<B>` |
| `conditional-alias` | `type ObjectOnly<T> = T extends object ? T : never` |
| `typeof-alias` | `type BOfValue = typeof someB` |
| `import-type-export-equals` | `type BAlias = import("./b")`, where b.d.ts ends with `export = B` |
| `alias-default-from-parameter` | `type Pass<T, U = T> = U` and `extends Pass<B>` |
| `mutually-recursive-aliases` | `type P<T> = T extends 1 ? Q<0> : never` and `type Q<T> = T extends 0 ? B : P<1>` |
| `function-type-return` | `extends ReturnType<MakeB>`, `type MakeB = () => B` |
| `declared-function-return` | `extends ReturnType<typeof makeB>`, `declare function makeB(): B` |
| `constructor-type-instance` | `extends InstanceType<NewB>`, `type NewB = new () => B` |
| `class-interface-merge` | `declare class A` merged with `interface A extends B` |
| `class-extends-interface-value` | `declare class B extends A`, where `A` is an interface and a variable |

Some shapes are left out because `--fast` without the scan already prints what tsgo prints for them at every setting:
two classes that extend each other (both lose their base), interfaces that extend each other inside a function
(resolved from the first one declared), `interface A extends SelfOfB` with `type SelfOfB = B["self"]`, `Partial<B>`,
`infer U extends B`, and loops through a base's type arguments (`Result<B["b"]>`, `Result<ReturnType<typeof b.f>>` as
in TypeScript's `skippedCircularMatcherBases` test, or `typeof M.b.f` with `M` a namespace).
