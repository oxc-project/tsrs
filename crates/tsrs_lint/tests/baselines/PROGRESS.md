# Rust tsgolint port

Initial corpus reference: tsgolint v7.0.2005 `4ebf80fd2b166cba4890c6896220fec4a1462b29`, typescript-go
`2bd066d87f5bafd315be9f40889d0a60b9e58e0b`, with all six shipped compiler patches.
Rule-level `REFERENCE` files record scoped refreshes from this initial corpus.

Every rule must pass its active upstream cases, options, diagnostic snapshots, fixes,
and suggestions before its implementation commit. Upstream skips remain explicit.

| Rule | Status |
| --- | --- |
| await-thenable | Updated to a871e687 |
| consistent-return | Updated to 0a392960 |
| consistent-type-exports | Updated to 2570759c |
| dot-notation | Updated to 7d27be54 |
| no-array-delete | Updated to 5717c616 (tsgolint #1597) |
| no-base-to-string | Updated to cf7d3e9a |
| no-confusing-void-expression | Updated to ebed7309 |
| no-deprecated | Updated to 451b730e (tsgolint #1595) |
| no-duplicate-type-constituents | Updated to 3d461129 (tsgolint #1592) |
| no-floating-promises | Updated to fc8c695c (tsgolint #1466, #1467, #1469, #1470, #1471) |
| no-for-in-array | Updated to Go HEAD |
| no-implied-eval | Updated to fc8c695c (tsgolint #1472, #1473) |
| no-meaningless-void-operator | Updated to fc8c695c (tsgolint #1475) |
| no-misused-promises | Updated to fc8c695c (tsgolint #1476, #1477, #1479, #1480, #1481, #1558) |
| no-misused-spread | Updated to Go HEAD |
| no-mixed-enums | Updated to fc8c695c (tsgolint #1482, #1483, #1484) |
| no-redundant-type-constituents | Updated to fc8c695c (tsgolint #1485, #1486, #1489-#1492) |
| no-unnecessary-boolean-literal-compare | Updated to f34954b2 (tsgolint #1593) |
| no-unnecessary-condition | Updated to fc8c695c (tsgolint #1494 to #1497 and #1499 to #1502) |
| no-unnecessary-qualifier | Updated to db8a0556 |
| no-unnecessary-template-expression | Updated to fc8c695c (tsgolint #1503 to #1508) |
| no-unnecessary-type-conversion | Updated to 545623a6 (tsgolint #1596) |
| no-unnecessary-type-arguments | Updated to fc8c695c (tsgolint #1509 and #1510) |
| no-unnecessary-type-parameters | Updated to fc8c695c (tsgolint #1520) |
| no-unnecessary-type-assertion | Updated to 376455db (tsgolint #1511, #1514, #1515) |
| no-useless-default-assignment | Updated to fc8c695c (tsgolint #1535 and #1550) |
| no-unsafe-argument | Updated to fc8c695c (tsgolint #1521, #1522) |
| no-unsafe-assignment | Updated to fc8c695c (tsgolint #1526, #1527, #1528) |
| no-unsafe-call | Updated to fc8c695c (tsgolint #1531, #1532) |
| no-unsafe-class-instance-assignment | Added from tsgolint #1372 |
| no-unsafe-enum-assignment | Updated to fc8c695c (tsgolint #1536, #1537, #1538, #1539, #1552) |
| no-unsafe-enum-comparison | Updated to a3d65118 |
| no-unsafe-member-access | Updated to fc8c695c (tsgolint #1542, #1543) |
| no-unsafe-return | Updated to fc8c695c (tsgolint #1529) |
| no-unsafe-type-assertion | Updated to fc8c695c (tsgolint #1534) |
| no-unsafe-unary-minus | Updated to Go HEAD |
| non-nullable-type-assertion-style | Updated to 020d62f7 |
| only-throw-error | Updated to Go HEAD |
| prefer-find | Updated to Go HEAD |
| prefer-includes | Updated to e07b7e73 |
| prefer-optional-chain | Updated to 93f0d7fe (tsgolint #1554, #1559, #1560) |
| prefer-nullish-coalescing | Updated to Go HEAD |
| prefer-promise-reject-errors | Updated to Go HEAD |
| prefer-readonly-parameter-types | Updated to Go HEAD |
| prefer-regexp-exec | Updated to baaf46bd |
| prefer-readonly | Updated to e4ed9da6 |
| prefer-reduce-type-parameter | Updated to Go HEAD |
| prefer-return-this-type | Updated to ad57e7cc |
| prefer-string-starts-ends-with | Updated to 8f5e7852 |
| promise-function-async | Updated to fc8c695c (tsgolint #1541) |
| related-getter-setter-pairs | Updated to Go HEAD |
| require-array-sort-compare | Updated to Go HEAD |
| require-await | Updated to fc8c695c (tsgolint #1558) |
| restrict-plus-operands | Updated to Go HEAD |
| restrict-template-expressions | Updated to c21e8f5e |
| return-await | Updated to Go HEAD |
| strict-boolean-expressions | Updated to 3e814af2 (tsgolint #1296) |
| strict-void-return | Updated to Go HEAD |
| switch-exhaustiveness-check | Updated to Go HEAD |
| unbound-method | Updated to e03ef6e1 |
| use-unknown-in-catch-callback-variable | Updated to Go HEAD |

## Additional Oxlint compatibility rules

These rules extend the original 59-rule inventory. Their source revisions are recorded separately.

| Rule | Status |
| --- | --- |
| no-generated-empty-object-type | Updated to 0b0a7d1b (tsgolint #1594) |
