# Preparing and publishing releases

Releases use [`cargo-release-oxc` 0.0.44](https://github.com/oxc-project/cargo-release-oxc) with
[`oxc_release.toml`](../oxc_release.toml). The 34 compiler, language-service and CLI crates are published to crates.io;
benchmarks, test helpers, task crates and the WebAssembly crate are excluded.

## Prepare a release

1. Run [Prepare Release](../.github/workflows/prepare_release.yml) from `main` with the next TypeScript-aligned version,
   such as `7.1.0-dev.1`, without a leading `v`.
2. Review the generated PR. It bumps Cargo and npm versions together, refreshes `Cargo.lock`, packages and builds
   every published crate, and generates `docs/releases/<version>.md` if notes do not already exist.
3. Merge the PR to trigger [Release Crates](../.github/workflows/release_crates.yml) and
   [Release](../.github/workflows/release.yml), which publish the crates and npm packages respectively. The npm
   workflow stages only `tsrs` for 2FA approval; platform and WASM packages publish directly. Approve `tsrs` on
   npmjs.com when the workflow requests it. The workflow then creates the GitHub release and deploys the playground.

Published crate manifests, workspace dependency versions, the private root `package.json` and all generated npm
packages share one version managed by `cargo-release-oxc update`. `[workspace.package] version` supplies the default
for unpublished support crates.

Both publishing workflows require Cargo and root npm versions to change in the same push to `main`. The crate
workflow watches only root `Cargo.toml`; unrelated manifest edits skip publication.

## Versioning

Versions follow the TypeScript release pinned in `[workspace.metadata.typescript]`. For one TypeScript cycle:

| TypeScript pin | tsrs releases |
| --- | --- |
| `7.2.0-dev.<date>`, before the 7.2 beta | `7.2.0-alpha.1`, `7.2.0-alpha.2` |
| `7.2.0-beta` | `7.2.0-beta.1`, `7.2.0-beta.2` |
| `7.2.0-dev.<date>`, after the 7.2 beta | `7.2.0-dev.1`, `7.2.0-dev.2` |
| `7.2.0-rc` | `7.2.0-rc.1`, `7.2.0-rc.2` |
| `7.2.0` | `7.2.0`, then `7.2.1` for a tsrs fix |
| `7.2.1` | the next patch, such as `7.2.2` |

While TypeScript is in prerelease, a release is TypeScript's version and channel plus a tsrs counter that starts at
`1` for each channel and goes up by one. Nightlies use `alpha` before the beta and `dev` after it, so each release
sorts after the one before it: SemVer sorts TypeScript's `dev` after `beta`. Once TypeScript is stable, tsrs keeps
its major and minor and counts its own patch releases, starting with the last prerelease's numbers (`7.2.0-rc.2` is
followed by `7.2.0`). The patch need not match TypeScript's: `7.2.2` can ship TypeScript `7.2.1`.

Prepare Release accepts only the next version under these rules and names it when the input is wrong. Generated npm
packages expose the pinned TypeScript version and source commit as `tsrs.typescriptVersion` and
`tsrs.typescriptCommit`, and `tsrs --version` prints them. Code that needs the TypeScript version should read
`tsrs.typescriptVersion`, not the package version.

Every release from `main` publishes to npm's `latest` tag and becomes the latest GitHub release. Cargo uses the same
version, and all native platform and WebAssembly npm packages move together. Tags and notes use the same version:
`v<version>` and `docs/releases/<version>.md`.

### Earlier formats

Following [#961](https://github.com/oxc-project/tsrs/issues/961), `7.1.0-beta.tsrs1` through `7.1.0-beta.tsrs9`
ended in an unpadded `tsrsN` identifier. SemVer compares it as text, so `tsrs10` would sort before `tsrs9`.
`7.1.0-dev.1`, for the TypeScript nightly pinned after the 7.1 beta, follows `7.1.0-beta.tsrs9`. `7.1.0-beta.tsrs1`
was published only to crates.io because its npm publication failed the installed-package smoke test.
`7.1.0-beta.tsrs2` was the first npm release in that format, replacing `0.25.0-ts7.1.0-beta`.

## Prepare locally

From a clean checkout:

```sh
cargo binstall cargo-release-oxc --version 0.0.44 --locked
mkdir -p target
cargo release-oxc update --release crates --version 7.1.0-dev.1
cargo check
node tools/release/crates.mjs --allow-dirty
```

Commit the version changes, updated lockfile and release notes in `docs/releases/<version>.md` together.
After changing the TypeScript pin, regenerate its release metadata with `node tools/gen-release-version.mjs`.

## Validate and retry

```sh
node tools/release/crates.mjs --check  # Check metadata, versions and the TypeScript pin
node tools/release/crates.mjs          # Package and compile all published crates
```

Use `--allow-dirty` for uncommitted changes or `--no-verify` to inspect archives without compiling them. Archives
are written to `target/package`; Cargo verifies unpublished dependency versions together using a temporary registry.

Run **Release Crates** manually from `main` with `dry_run` enabled to validate without publishing. Disable it to
publish or retry a partial release. Releases run serially, and retries skip versions already on crates.io.

## Publishing configuration

For the npm `tsrs` package, configure its trusted publisher for repository `oxc-project/tsrs`, workflow
`release.yml`, no environment, and staged publishing only. Keep direct publishing enabled for the platform and
WASM packages.

Review and approve `tsrs` on npmjs.com or locally with `pnpm stage list tsrs`, `pnpm stage view <stage-id>` and
`pnpm stage approve <stage-id>` (with maintainer 2FA). The workflow waits up to 30 minutes for
approval and registry availability. If it times out, approve `tsrs` and rerun the failed jobs in the same workflow run.

The GitHub `crates` environment permits deployments only from `main`. Crates.io trusted publishing uses OIDC with
these settings for each crate:

- Repository owner: `oxc-project`
- Repository name: `tsrs`
- Workflow filename: `release_crates.yml`
- Environment: `crates`

[Initial publication requires a crates.io API token](https://crates.io/docs/trusted-publishing). Publish a new crate
locally, then configure its trusted publisher. With local credentials and `cargo-release-oxc` installed:

```sh
mkdir -p target
cargo release-oxc publish --release crates
```

Keep the local `target` directory even with a custom `CARGO_TARGET_DIR`: the tool writes `target/CRATES_VERSION` there.
The prepare workflow uses the same `CAPTAIN_ID` / `CAPTAIN_KEY` GitHub App credentials as TypeScript sync so its PRs
trigger CI.
