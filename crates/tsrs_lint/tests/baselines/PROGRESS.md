# Rust tsgolint port

Initial corpus reference: tsgolint v7.0.2005 `4ebf80fd2b166cba4890c6896220fec4a1462b29`, typescript-go
`2bd066d87f5bafd315be9f40889d0a60b9e58e0b`, with all six shipped compiler patches.
Rule-level `REFERENCE` files record scoped refreshes from this initial corpus.

Every rule must pass its active upstream cases, options, diagnostic snapshots, fixes,
and suggestions before its implementation commit. Upstream skips remain explicit.

| Rule | Status |
| --- | --- |
| await-thenable | Updated to e1015111 |
| consistent-return | Updated to Go HEAD |
| consistent-type-exports | Updated to Go HEAD |
| dot-notation | Updated to Go HEAD |
| no-array-delete | Updated to Go HEAD |
| no-base-to-string | Updated to 7f5c22e5 |
| no-confusing-void-expression | Updated to Go HEAD |
| no-deprecated | Updated to Go HEAD |
| no-duplicate-type-constituents | Updated to 840816e9 |
| no-floating-promises | Updated to 1696fe03 |
| no-for-in-array | Updated to Go HEAD |
| no-implied-eval | Updated to Go HEAD |
| no-meaningless-void-operator | Updated to bcdea900 |
| no-misused-promises | Updated to 1ae4bbd5 |
| no-misused-spread | Updated to Go HEAD |
| no-mixed-enums | Updated to ddba56df |
| no-redundant-type-constituents | Updated to Go HEAD |
| no-unnecessary-boolean-literal-compare | Updated to ada797a9 |
| no-unnecessary-condition | Updated to 1ddc4e75 |
| no-unnecessary-qualifier | Updated to db8a0556 |
| no-unnecessary-template-expression | Updated to fc051153 |
| no-unnecessary-type-conversion | Updated to Go HEAD |
| no-unnecessary-type-arguments | Updated to c03595f3 |
| no-unnecessary-type-parameters | Updated to Go HEAD |
| no-unnecessary-type-assertion | Updated to 24dd5a19 |
| no-useless-default-assignment | Updated to 32380555 |
| no-unsafe-argument | Updated to Go HEAD |
| no-unsafe-assignment | Updated through `6b043c5f3dd1` |
| no-unsafe-call | Updated to Go HEAD |
| no-unsafe-class-instance-assignment | Added from tsgolint #1372 |
| no-unsafe-enum-assignment | Updated to Go HEAD |
| no-unsafe-enum-comparison | Updated to a3d65118 |
| no-unsafe-member-access | Updated to Go HEAD |
| no-unsafe-return | Updated to Go HEAD |
| no-unsafe-type-assertion | Updated to Go HEAD |
| no-unsafe-unary-minus | Updated to Go HEAD |
| non-nullable-type-assertion-style | Updated to 020d62f7 |
| only-throw-error | Updated to Go HEAD |
| prefer-find | Updated to Go HEAD |
| prefer-includes | Updated to e07b7e73 |
| prefer-optional-chain | Updated to 566bb95a |
| prefer-nullish-coalescing | Updated to Go HEAD |
| prefer-promise-reject-errors | Updated to Go HEAD |
| prefer-readonly-parameter-types | Updated to Go HEAD |
| prefer-regexp-exec | Updated to baaf46bd |
| prefer-readonly | Updated to e4ed9da6 |
| prefer-reduce-type-parameter | Updated to Go HEAD |
| prefer-return-this-type | Updated to ad57e7cc |
| prefer-string-starts-ends-with | Updated to 8f5e7852 |
| promise-function-async | Updated to b28c8705 |
| related-getter-setter-pairs | Updated to Go HEAD |
| require-array-sort-compare | Updated to Go HEAD |
| require-await | Updated to Go HEAD |
| restrict-plus-operands | Updated to Go HEAD |
| restrict-template-expressions | Updated to c21e8f5e |
| return-await | Updated to Go HEAD |
| strict-boolean-expressions | Updated to Go HEAD |
| strict-void-return | Updated to Go HEAD |
| switch-exhaustiveness-check | Updated to Go HEAD |
| unbound-method | Updated to Go HEAD |
| use-unknown-in-catch-callback-variable | Updated to Go HEAD |

## Additional Oxlint compatibility rules

These rules extend the original 59-rule inventory. Their source revisions are recorded separately.

| Rule | Status |
| --- | --- |
| no-generated-empty-object-type | Updated to Go HEAD |
