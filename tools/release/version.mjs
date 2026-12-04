import fs from "node:fs";
import path from "node:path";

// Use numbers npm and Cargo can both represent, and reject SemVer's leading-zero aliases.
export function parseVersion(version) {
    const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/.exec(version);
    if (!match) throw new Error(`Invalid release version: ${version}`);
    const core = match.slice(1, 4).map(BigInt);
    const prerelease = match[4]?.split(".") ?? [];
    if (core.some(part => part > BigInt(Number.MAX_SAFE_INTEGER)) || prerelease.some(part =>
        /^0\d+$/.test(part) || (/^\d+$/.test(part) && BigInt(part) > BigInt(Number.MAX_SAFE_INTEGER)),
    )) {
        throw new Error(`Invalid release version: ${version}`);
    }
    return { core, prerelease };
}

export function compareVersions(left, right) {
    const a = parseVersion(left);
    const b = parseVersion(right);
    const compare = (x, y) => x < y ? -1 : x > y ? 1 : 0;
    for (let i = 0; i < 3; i++) {
        const order = compare(a.core[i], b.core[i]);
        if (order) return order;
    }
    if (!a.prerelease.length || !b.prerelease.length) return compare(!a.prerelease.length, !b.prerelease.length);
    for (let i = 0; i < Math.max(a.prerelease.length, b.prerelease.length); i++) {
        const x = a.prerelease[i];
        const y = b.prerelease[i];
        if (x === undefined || y === undefined) return compare(x !== undefined, y !== undefined);
        const numericX = /^\d+$/.test(x);
        const numericY = /^\d+$/.test(y);
        const order = numericX && numericY ? compare(BigInt(x), BigInt(y))
            : numericX !== numericY ? compare(!numericX, !numericY) : compare(x, y);
        if (order) return order;
    }
    return 0;
}

export function distTag(version) {
    parseVersion(version);
    return "latest";
}

// tsrs versions follow the pinned TypeScript release. While TypeScript is in prerelease, tsrs releases are
// <TypeScript X.Y.Z>-<channel>.<N> with tsrs's own counter N (7.1.0-rc.1, 7.1.0-rc.2). Nightlies use "alpha" before
// that version's beta and "dev" after it, so versions sort in release order (TypeScript's own "dev" sorts after
// "beta"). Once TypeScript is stable, tsrs releases are X.Y.P with tsrs's own patch number: 7.1.0, then 7.1.1 for a
// tsrs fix, so P need not match TypeScript's patch. The exact pin stays in npm metadata and `tsrs --version`.
function channels(typescriptVersion) {
    const label = parseVersion(typescriptVersion).prerelease[0];
    if (label === undefined) return [];
    if (label === "dev") return ["alpha", "dev"];
    if (label === "beta" || label === "rc") return [label];
    throw new Error(`Unsupported TypeScript prerelease channel in ${typescriptVersion}`);
}

export function validateReleaseVersion(version, typescriptVersion) {
    const release = parseVersion(version);
    const upstream = parseVersion(typescriptVersion);
    const labels = channels(typescriptVersion);
    if (!labels.length) {
        if (release.prerelease.length || release.core[0] !== upstream.core[0] || release.core[1] !== upstream.core[1]) {
            throw new Error(`${version} must be ${upstream.core.slice(0, 2).join(".")}.<patch> for TypeScript ${typescriptVersion}`);
        }
        return;
    }
    const [label, counter, ...rest] = release.prerelease;
    if (release.core.some((part, index) => part !== upstream.core[index]) || !labels.includes(label)
        || !/^[1-9]\d*$/.test(counter ?? "") || rest.length) {
        throw new Error(`${version} must be ${upstream.core.join(".")}-${labels.join("|")}.<N> for TypeScript ${typescriptVersion}`);
    }
}

// The only version allowed after `current` for this TypeScript pin.
export function nextVersion(current, typescriptVersion) {
    const previous = parseVersion(current);
    const upstream = parseVersion(typescriptVersion);
    const [major, minor] = upstream.core;
    if (!upstream.prerelease.length) {
        if (previous.core[0] !== major || previous.core[1] !== minor) return `${major}.${minor}.0`;
        // The first stable release drops the prerelease (7.1.0-rc.2 -> 7.1.0); later ones bump tsrs's patch.
        return previous.prerelease.length ? previous.core.join(".") : `${major}.${minor}.${previous.core[2] + 1n}`;
    }
    const core = upstream.core.join(".");
    const sameCore = previous.core.every((part, index) => part === upstream.core[index]);
    let label = channels(typescriptVersion)[0];
    if (label === "alpha" && sameCore && compareVersions(current, `${core}-beta`) >= 0) label = "dev";
    const [previousLabel, previousCounter, ...rest] = previous.prerelease;
    const continues = sameCore && previousLabel === label && /^[1-9]\d*$/.test(previousCounter ?? "") && !rest.length;
    return `${core}-${label}.${continues ? BigInt(previousCounter) + 1n : 1n}`;
}

export function validateNextVersion(current, requested, typescriptVersion) {
    validateReleaseVersion(requested, typescriptVersion);
    const expected = nextVersion(current, typescriptVersion);
    if (requested !== expected) throw new Error(`Expected ${expected} after ${current} for TypeScript ${typescriptVersion}`);
    if (compareVersions(requested, current) <= 0) throw new Error(`${requested} must be newer than ${current}`);
}

// Reading the pin does not require an aligned version: upstream sync prepares the pin before a release bump.
export function readVersions(root) {
    const cargo = fs.readFileSync(path.join(root, "Cargo.toml"), "utf8");
    const version = cargo.match(/^tsrs_cli\s*=\s*\{[^}]*\bversion\s*=\s*"([^"]+)"/m)?.[1];
    const table = cargo.split("[workspace.metadata.typescript]")[1]?.split(/^\[/m)[0] ?? "";
    const pin = Object.fromEntries([...table.matchAll(/^(version|commit|nightly)\s*=\s*"([^"]+)"/gm)].map(match => [match[1], match[2]]));
    if (!version || !pin.version || !pin.nightly || !/^[0-9a-f]{40}$/.test(pin.commit ?? "")) {
        throw new Error("Cargo.toml needs a versioned tsrs_cli workspace dependency and the TypeScript version/commit/nightly pin");
    }
    return {
        version,
        crateVersion: version,
        typescriptVersion: pin.version,
        typescriptCommit: pin.commit,
        typescriptNightly: pin.nightly,
    };
}
