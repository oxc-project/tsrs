# TypeScript 7.1 stable catch-up

Batch 9 follows the [RC port](typescript-7.1-nightly-ports.md). The 13 entries follow
`752806420946..715a8bf8d11b` on `release-7.1`, one tsrs commit per upstream change.
Validation uses the final published compiler and its matching source, not intermediate builds.

| Upstream | Port |
| --- | --- |
| `dd4f06011ccc` | Escape edits according to their destination (strings, snippets, JSX, JSON, JSDoc and reference paths). Preserve non-identifier exports in indexed type queries and exclude them from identifier-only alias searches. The Go harness supplies the updated rename placeholder. |
