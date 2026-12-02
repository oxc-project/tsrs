# TypeScript 7.1 nightly catch-up ports

This log records the move from the `v7.1-beta` tag (`3e9236361fa97a9e6c685f4833ac457ae2d8c50a`) to the
`typescript@7.1.0-dev.20261202.1` nightly (`23091b541b898c22c9695f72b417bdb631261c37`): 241 upstream commits, ported in
upstream order with one tsrs commit per upstream commit, as in [the source-upgrade log](typescript-623-ports.md). Each
tsrs commit carries an `Upstream-Commit` trailer; upstream changes that need no Rust code get an evidence-only commit
that adds their entry here. The work lands in seven stacked batches, each ending on a published nightly so its output
can be checked against Microsoft's compiler build for that day:

| Batch | Ends at nightly | Upstream end commit | Commits |
| --- | --- | --- | ---: |
| 1 | `7.1.0-dev.20261030.1` | `0b0aeb31e416c280bcbef7d7734aa21e7d999cdd` | 36 |
| 2 | `7.1.0-dev.20261103.1` | `042e0fb9574980bd67964165df295e629f834fe3` | 27 |
| 3 | `7.1.0-dev.20261106.1` | `a59fafb8e7b5b2efef0568149fea03caad02356a` | 33 |
| 4 | `7.1.0-dev.20261113.1` | `056d69edb807d4cd4351059f084a7f191c6aea0f` | 28 |
| 5 | `7.1.0-dev.20261117.1` | `68672025cc6f01c845051d9f9b04200b0382942c` | 27 |
| 6 | `7.1.0-dev.20261120.1` | `f5a247c0ca4e85f1f6ed304c71f149c9f6b3290e` | 45 |
| 7 | `7.1.0-dev.20261202.1` | `23091b541b898c22c9695f72b417bdb631261c37` | 45 |

Within a batch the published pin (Cargo metadata, npm dependency, benchmark snapshots) stays on the previous nightly;
only the ignored `ts-ref` checkout advances to each ported commit. The batch's last commit moves the pin.

## Per-commit gate

Every commit that changes a compiler input runs the same gate at its exact upstream source, on a Linux arm64 build
machine (32 cores) with the `ci` profile:

- the full compiler and conformance suites with every baseline kind (`tsrs-test run --suite all --baselines all`),
  once in Go's single-threaded checker history and once in fast mode (canonical history, parallel checking);
- a comparison of all twelve complete pass lists (six baseline kinds, two modes) with the preceding commit's gate:
  no pass may be lost, except for upstream fixtures that the commit removes or renames;
- `tools/regressions.sh`, source lint and script checks, generated-code freshness (`tools/gen-check.sh`),
  warnings-denied Clippy on all targets and the full workspace test suite;
- for language-service changes, the Go fourslash gate; for API and SDK changes, the vendored SDK check and the upstream
  Node API suites against both the Go server built from the same commit and tsrs.

An entry below gives the counts only where they change. Evidence-only commits whose compiler inputs are identical to
the preceding commit's reuse its gate.

## Batch 1: `v7.1-beta` → `7.1.0-dev.20261030.1`

### 01. `6b2907c54b` — [api] Client performance optimizations

Upstream `6b2907c54b37f867f26346cddfbfc033be537cb0` (#64823) changes the Node API protocol for a faster client:
projects get a numeric `handle` (kept across snapshot clones, new when a project is recreated) that requests send
instead of the logical project ID; response node handles become `index.kind.#sourceFileID.path` and requests send
`index.#sourceFileID`, resolved with the new `Program.GetSourceFileByNodeID`, so a handle names one exact AST; and
type `objectFlags`, `isTupleType`, `value` and `isThisType`, symbol `checkFlags` and signature `flags` become
`omitzero`. The SDK client is rewritten around these. tsrs follows without deviation: `tsrs_project` adds `Handle`,
`Project::handle` and `ProjectCollection::get_project_by_handle`; `tsrs_compiler` adds
`Program::get_source_file_by_node_id`; `tsrs_api_codec` writes the new response handle and parses the request form
(with Go's `strconv.ParseUint` error text); `tsrs_api` decodes `project` as a uint64 (params table and checker lane),
keys its registries by handle, adds `handle` to project responses, passes the logical ID only to the language service
and the auto-import registry, and omits the `omitzero` fields. `npm/tsrs` is synced to the commit; no patch changed.

Go's new `nodehandle_test.go` and the API `projecthandle_test.go` are ported (`nodehandle_test.rs`,
`projecthandle_test.rs`, a second session standing in for Go's separately parsed AST), with the new handle assertions
in `session_apistate_test.rs`; `project/projecthandle_test.go` reads unexported collection fields and has no
integration home (the API tests cover its clone, removal and recreation cases). Existing API tests now send handles.
The checker lane's Go goldens were re-recorded from this commit with `regen.sh`, its probe now sending handles and
request node handles: `go_probe_6b2907c5.jsonl` and `go_flags_6b2907c5.jsonl` replace the b85298b6 files, and the 23
shape responses this commit changes (against a recording at its parent) are a new override file,
`go_shapes_6b2907c5_handles.jsonl`. The comparisons normalize project handles and the file id inside node handles,
both per-process counters. A full shapes re-recording also differs in 15 responses that already changed before the
pin (wrong-kind casts now panic `Invalid type cast` since upstream f3a9375b5, and an absent `file` panics
`path must not be empty`); those stay on the old recording and are left for a separate fix. Node API parity:
`lifecycle` sends handles (its soft golden re-recorded from the Go oracle), and `async-export-symbol` normalizes the
file id and is re-recorded. The published pin is unchanged.

Gate `c01-6b2907c54-r2` passes (the first run failed only Clippy on an inlinable format argument in the Linux-only
memory test). Both conformance histories keep 13,700 diagnostic, 12,998 type/symbol, 13,626 JavaScript, 149
JavaScript-map and 156 source-map passes; all twelve pass lists equal the base gate's (`base-5ba55790`, compared
with the gate's rule because the box had no accepted run linked yet). The workspace runs 1,531 tests (the three new
ones included); the upstream and parity Node API suites pass 947 of 950 tests with 3 todo on both the Go server built
from this commit and tsrs, and the SDK copy matches the commit.
