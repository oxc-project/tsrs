# TypeScript 7.1 stable catch-up

Batch 9 follows the [RC port](typescript-7.1-nightly-ports.md). The 13 entries follow
`752806420946..715a8bf8d11b` on `release-7.1`, one tsrs commit per upstream change.
Validation uses the final published compiler and its matching source, not intermediate builds.

| Upstream | Port |
| --- | --- |
| `dd4f06011ccc` | Escape edits according to their destination (strings, snippets, JSX, JSON, JSDoc and reference paths). Preserve non-identifier exports in indexed type queries and exclude them from identifier-only alias searches. The Go harness supplies the updated rename placeholder. |
| `8659af1eb22b` | Resolve referenced mapped sources by exact path and prefer the missing declaration diagnostic. Read mapper manifests without running them; report a disabled mapper only when its files are loaded, and do not register editor selectors without trust. Expand `runExternalCode` variants before parsing configs, carry references and mappers through both programs, and compare mapped text and diagnostics with Go using the in-process test spawner. The fixture filesystem contains only declared inputs, so it includes paired declarations as Go does; normal projects still suppress mapped build outputs on wildcard discovery. |
| `9bf8d16d093e` | Require workspace containment or a matching ancestor realpath before loading mapper packages. Keep symlinks inside a workspace valid. |
| `017c1a52d01a` | Use the owning config for referenced mapper transforms, resolution, diagnostics and edits. Retain transitive mapper projects and watch their manifests. Cover supplemental emit and five root/child configuration combinations. |
| `4e043ccfd005` | Already matched: the shared transpile path in `crates/tsrs_api/src/transpile.rs` sets `program_options.single_threaded = Tristate::True` for both module and declaration transpilation. No behavior change needed. |
| `09642cbb1a3f` | Honor the optional LSP nodeExecutablePath when spawning a mapper whose first argument is exactly node. Keep explicit paths and other commands unchanged. |
| `fa5995708b96` | Expose checker.getSymbolFlags and the commonJsModuleIndicator source-file node. Sync SDK declarations and tests, update the server inventory and regenerate protocol v10 fixtures with the pinned Go and Node encoders. |
| `f79767dbd4b6` | Resolve native optional packages relative to the installation. Apply upstream Windows search bounds and POSIX ownership checks, retaining the explicit TSRS_BINARY override and tsrs platform names. |
| `eb0fd83111ee` | Reject runExternalCode in response files, consuming an explicit boolean or null value without treating it as an input file. |
| `bb78358f01e9` | Sync the vendored JSON-RPC scheduling changes for environments without setImmediate. |
| `5606cf34ac68` | Set the TypeScript source default to 7.1.2 and refresh version-dependent module-resolution and build-info expectations from Go. The tsrs package version stays at 7.1.0-rc.5. |
| `022951a99f11` | Sync WasmTransport so a failed reactor cannot be reused for later requests. |
| `715a8bf8d11b` | Return an undefined location instead of dereferencing missing syntax for inherited mapper options. Cover nested, array, empty and unknown-mapper paths. Pin tooling, SDK and reference metadata to the final 7.1.2 source. |
