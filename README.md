# `tsrs`

[![npm](https://img.shields.io/npm/v/tsrs)](https://www.npmjs.com/package/tsrs)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/oxc-project/tsrs/blob/main/LICENSE)

`tsrs` is a drop-in replacement for the TypeScript 7 compiler and language server, written in Rust.
Our goal is 100% conformance, with much lower memory use and faster type checking. [Read the announcement](https://blog.cloudflare.com/typescript-rust-port/).

## Get started

```sh
pnpm add -D tsrs
pnpm exec tsrs --noEmit --fast
```

`--fast` enables performance optimizations, including adaptive checker counts and additional caches.
See [fast mode](#fast-mode) for details.

You can try `tsrs` today and give us feedback on performance, memory usage, and conformance.
Try checking and emitting code in the [browser playground](https://tsrs-playground.void.app).

<a href="https://github.com/oxc-project/tsrs/blob/main/bench/RESULTS.md">
  <img alt="tsrs --fast, tsrs and TypeScript 7.1 beta: check time and peak memory by project" src="https://raw.githubusercontent.com/oxc-project/tsrs/main/bench/benchmark.svg">
</a>

## Conformance

We aim to release a stable version against TypeScript 7.1 with 100% conformance.
See [compatibility and evidence](https://github.com/oxc-project/tsrs/blob/main/docs/COMPATIBILITY.md)
for supported features and known gaps.

Default mode preserves the pinned TypeScript compiler's checker behavior, including known diagnostic differences
when checker count or file order changes. This sensitivity is inherited from TypeScript itself. See
[differences from pinned TypeScript](https://github.com/oxc-project/tsrs/blob/main/docs/DEFAULTS.md) for the remaining
runtime differences and unsupported features.

## Versioning

tsrs takes its major and minor version from the TypeScript release it ports and keeps the patch number for itself.
On a TypeScript beta or RC, a release adds a tsrs counter: `7.1.0-rc.1`, then `7.1.0-rc.2`. Once that TypeScript
minor is stable, the first release is `7.1.0`, and each later one bumps the patch, whether it fixes tsrs or picks up a
TypeScript patch. TypeScript numbers its RC `X.Y.1-rc` and its first stable `X.Y.2`, so the patch numbers differ:

| Event | TypeScript pin | tsrs release |
| --- | --- | --- |
| Last release in the earlier format | `7.1.0-beta` | `7.1.0-beta.tsrs9` |
| TypeScript 7.1 RC | `7.1.1-rc` | `7.1.0-rc.1` |
| tsrs fix | `7.1.1-rc` | `7.1.0-rc.2` |
| TypeScript 7.1 ships | `7.1.2` | `7.1.0` |
| tsrs fix | `7.1.2` | `7.1.1` |
| TypeScript patch | `7.1.3` | `7.1.2` |
| TypeScript 7.2 beta | `7.2.0-beta` | `7.2.0-beta.1` |
| TypeScript 7.2 RC | `7.2.1-rc` | `7.2.0-rc.1` |
| TypeScript 7.2 ships | `7.2.2` | `7.2.0` |

Releases publish to npm's `latest` tag, and `tsrs --version` and npm metadata name the exact TypeScript version and
commit. [Versioning and releases](https://github.com/oxc-project/tsrs/blob/main/docs/RELEASING_CRATES.md#versioning)
has the release rules and the parts of the scheme that aren't built yet.

## Fast mode

The following defaults and opt-in preset are available in **0.20.0** and later.

By default, tsrs follows the pinned TypeScript compiler's checker settings: four checkers (capped by file count),
Go's file assignment and checker history. Enable the fast preset with `--fast` or
`TSRS_FAST=1`:

```sh
pnpm exec tsrs --noEmit --fast
# Or enable the same preset through the environment:
TSRS_FAST=1 pnpm exec tsrs --noEmit
```

Fast mode adapts checker counts to the machine and project, groups related work together, and enables additional
caches and memory optimizations. It keeps `strict`, `skipLibCheck`, `noCheck` and other checking options as configured.

See [performance options](https://github.com/oxc-project/tsrs/blob/main/docs/USAGE.md#performance-options)
for configuration, behavior and incremental-cache details.

## Type-aware lint

`tsrs-lint` can replace tsgolint as the backend for [Oxlint](https://oxc.rs)'s type-aware rules. With `--type-check`,
the same run also reports the type errors of the files Oxlint lints, as tsgolint does. Available in tsrs **0.23.0** and
later. Oxlint **1.92.0** and later finds `tsrs-lint` when `tsrs` is installed and uses it in place of oxlint-tsgolint:

```sh
pnpm add -D oxlint tsrs
TSRS_FAST=1 pnpm exec oxlint --type-aware --type-check
```

Files Oxlint does not lint are not type-checked, so keep a separate `tsrs --noEmit` run to check whole tsconfig
programs. See [type checking in the lint run](https://github.com/oxc-project/tsrs/blob/main/tools/tsgolint/README.md#type-checking-in-the-lint-run).
The chart below was measured with tsrs 0.24.0, when `--type-check` checked whole tsconfig programs.

<a href="https://github.com/oxc-project/tsrs/blob/main/bench/lint-typecheck/RESULTS.md">
  <img alt="Type-aware lint plus type check on 8 cores: wall time, CPU time and peak memory of one Oxlint run with tsrs, Oxlint with tsrs plus a separate tsrs check, Oxlint with tsgolint plus tsgo, and ESLint with typescript-eslint plus tsc" src="https://raw.githubusercontent.com/oxc-project/tsrs/main/bench/lint-typecheck/chart.svg">
</a>

## Extra features

[`@tsrs/wasm`](https://github.com/oxc-project/tsrs/blob/main/npm/tsrs-wasm/README.md) provides WebAssembly support
targeting `wasm32-wasip1` (WASI Preview 1).

## Learn more

- [CLI usage and memory tuning](https://github.com/oxc-project/tsrs/blob/main/docs/USAGE.md)
- [Editor setup](https://github.com/oxc-project/tsrs/blob/main/docs/LSP.md#editor-setup)
- [Node API](https://github.com/oxc-project/tsrs/blob/main/docs/NODE_API.md)
- [WebAssembly for Node and browsers](https://github.com/oxc-project/tsrs/blob/main/npm/tsrs-wasm/README.md)
- [Benchmarks and methodology](https://github.com/oxc-project/tsrs/blob/main/bench/README.md)
- [Release notes](https://github.com/oxc-project/tsrs/blob/main/docs/STATUS.md)
- [Engineering notes](https://github.com/oxc-project/tsrs/blob/main/notes/README.md)

## Contributing

The [issue tracker](https://github.com/oxc-project/tsrs/issues) is open for bug reports. Please include a minimal reproduction.
Pull requests remain closed because we don't have the bandwidth to review them.

See the [contributing guide](https://github.com/oxc-project/tsrs/blob/main/CONTRIBUTING.md)
for building from source and running the suites, the [Code of Conduct](https://github.com/oxc-project/tsrs/blob/main/CODE_OF_CONDUCT.md), and
[security policy](https://github.com/oxc-project/tsrs/blob/main/SECURITY.md) for reporting vulnerabilities.

## Acknowledgments

We thank the following organizations and contributors:

<p>
  <a href="https://depot.dev">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/oxc-project/tsrs/main/assets/sponsors/depot-dark.svg">
      <img alt="Depot" src="https://raw.githubusercontent.com/oxc-project/tsrs/main/assets/sponsors/depot-light.svg" height="32">
    </picture>
  </a>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <a href="https://www.owner.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/oxc-project/tsrs/main/assets/sponsors/owner-dark.svg">
      <img alt="Owner.com" src="https://raw.githubusercontent.com/oxc-project/tsrs/main/assets/sponsors/owner-light.svg" height="32">
    </picture>
  </a>
</p>

- [Depot CI](https://depot.dev) for sponsoring our continuous integration.
- [Owner.com](https://www.owner.com) for sponsoring the initial work.
- [Max Schwenk](https://github.com/maschwenk) for the port.
- [@walkerdb](https://github.com/walkerdb) for improvements to the project.
- [@JiangWeixian](https://github.com/JiangWeixian) for transferring the `tsrs` npm package name.

We extend special thanks to the [TypeScript team](https://www.typescriptlang.org/) for their support.

## License

`tsrs` is a derivative of TypeScript (Copyright Microsoft Corporation), licensed under [Apache-2.0](https://github.com/oxc-project/tsrs/blob/main/LICENSE).
The bundled `lib.*.d.ts` files are TypeScript's. See [NOTICE](https://github.com/oxc-project/tsrs/blob/main/NOTICE) for attribution.
Not affiliated with or endorsed by Microsoft.
