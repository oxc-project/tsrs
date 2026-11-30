# Preparing and publishing releases

Releases use [`cargo-release-oxc` 0.0.44](https://github.com/oxc-project/cargo-release-oxc) with
[`oxc_release.toml`](../oxc_release.toml). The 34 compiler, language-service and CLI crates are published to crates.io;
benchmarks, test helpers, task crates and the WebAssembly crate are excluded.

## Prepare a release

1. Run [Prepare Release](../.github/workflows/prepare_release.yml) from `main` with the next TypeScript-aligned version,
   such as `7.1.0-beta.tsrs2`, without a leading `v`.
2. Review the generated PR. It bumps Cargo and npm versions together, refreshes `Cargo.lock`, packages and builds
   every published crate, and generates `docs/releases/<version>.md` if notes do not already exist.
3. Merge the PR to trigger [Release Crates](../.github/workflows/release_crates.yml) and
   [Release](../.github/workflows/release.yml), which publish the crates and npm `@tsrs` packages and stage `tsrs`.
4. Review and approve the staged `tsrs` package with 2FA, then run
   [Finalize Release](../.github/workflows/finalize_release.yml) from `main` with the successful Release run ID.
   It verifies every package, tarball and distribution tag before creating the GitHub release and deploying the
   playground from the original release commit and WebAssembly artifact.

Published crate manifests, workspace dependency versions, the private root `package.json` and all generated npm
packages share one version managed by `cargo-release-oxc update`. `[workspace.package] version` supplies the default
for unpublished support crates.

Both publishing workflows require Cargo and root npm versions to change in the same push to `main`. The crate
workflow watches only root `Cargo.toml`; unrelated manifest edits skip publication.

## Versioning

Following [#961](https://github.com/oxc-project/tsrs/issues/961), versions keep TypeScript's numeric version and
append an unpadded tsrs revision as a SemVer prerelease identifier:

| TypeScript reference | First tsrs release | Next tsrs fix |
| --- | --- | --- |
| `7.0.2` | `7.0.2-tsrs1` | `7.0.2-tsrs2` |
| `7.1.0` | `7.1.0-tsrs1` | `7.1.0-tsrs2` |
| `7.1.0-beta` | `7.1.0-beta.tsrs1` | `7.1.0-beta.tsrs2` |
| `7.1.0-dev.20261112` | `7.1.0-alpha.20261112.tsrs1` | `7.1.0-alpha.20261112.tsrs2` |

SemVer forbids leading zeros in numeric components, so `7.1.0001-beta` and `7.1.0-beta.0001` are invalid.
`tsrs1` is a valid nonnumeric identifier. Revisions are positive integers without leading zeros.

SemVer compares `tsrsN` as text, so `tsrs10` sorts before `tsrs9`. Sequential revisions on the same TypeScript
version therefore run from `tsrs1` through `tsrs9`; further sequential releases require a new TypeScript version.
Release checks reject any transition that moves backwards, including `tsrs9` to `tsrs10`.

Increment the revision for a fix against the same upstream version; reset it to `1` for a new upstream version.
Nightly `dev` labels map to `alpha` so they sort before beta, rc and stable-reference releases. The exact upstream
nightly version stays in metadata. Every requested release must increase in SemVer order; channel transitions
that would move backwards are rejected. For example:

```text
7.1.0-alpha.20261112.tsrs1 < 7.1.0-beta.tsrs1 < 7.1.0-tsrs1 < 7.1.0-tsrs2
```

These versions are all SemVer prereleases, including those targeting stable TypeScript. They publish to npm's
`next` tag and create GitHub prereleases. Tags and notes use the same version: `v<version>` and
`docs/releases/<version>.md`. Build metadata such as `+tsrs1` cannot replace the prerelease identifier because
SemVer ignores it when ordering releases.

The first release under this scheme is `7.1.0-beta.tsrs1`, published only to crates.io: its npm publication failed the
installed-package smoke test. `7.1.0-beta.tsrs2` is the first npm release, replacing `0.25.0-ts7.1.0-beta`. Cargo uses
the same version, and all native platform and WebAssembly npm packages move together. The pinned TypeScript version,
matching npm compiler package and exact source commit remain in `[workspace.metadata.typescript]`; generated npm
packages expose the version and commit through their `tsrs` metadata. Compiler compatibility uses that TypeScript
version, independently of the tsrs counter.

## Prepare locally

From a clean checkout:

```sh
cargo binstall cargo-release-oxc --version 0.0.44 --locked
mkdir -p target
cargo release-oxc update --release crates --version 7.1.0-beta.tsrs2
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

### npm

For `tsrs`, `@tsrs/wasm` and every `@tsrs` platform package, configure a trusted publisher on npmjs.com:

- Repository owner: `oxc-project`
- Repository name: `tsrs`
- Workflow filename: `release.yml`
- Environment: leave empty
- Allowed actions for `tsrs`: allow `npm stage publish`; disable direct `npm publish` and `npm dist-tag`
- Allowed actions for `@tsrs/wasm` and platform packages: allow direct `npm publish`

The release job installs npm 11.19.1 (staged publishing requires npm 11.15.0 or newer). It publishes the platform
packages directly and waits for their metadata and tarballs to be available before staging `tsrs`. It also publishes
`@tsrs/wasm` directly. Its summary lists the packages and the run ID needed for finalization. Manual **Release** runs
default to `dry_run`; they neither publish nor stage packages and do not qualify for finalization.

Review `tsrs` in npmjs.com's **Staged Packages** tab, or use these commands while logged in locally with
an npm account that has publish access and 2FA enabled:

```sh
npm stage list tsrs
npm stage view <stage-id>
npm stage download <stage-id>
npm stage approve <stage-id>
```

Approve `tsrs` with maintainer 2FA. The platform and WASM packages are published directly by CI and need no
approval. To discard a staged `tsrs` version, use `npm stage reject <stage-id>`.

After approval, dispatch **Finalize Release** from `main` with `run_id` set to the successful **Release** run ID.
Finalization rejects dry runs and waits up to 30 minutes for all versions, tarballs and intended tags to become
public. It can be rerun after approval or a deployment failure without rebuilding or restaging packages.
Rerunning **Release** skips already published packages and an already staged `tsrs` version; use `npm stage list tsrs`
to inspect an existing stage. If `tsrs` was rejected, stage the release again before finalizing.

See npm's [staged publishing](https://docs.npmjs.com/staged-publishing/) and
[trusted publisher](https://docs.npmjs.com/trusted-publishers/) documentation for account setup and review details.

### crates.io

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
