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

// tsrs takes its major and minor from the pinned TypeScript release and keeps the patch number for itself. On a
// TypeScript beta or RC pin a release is <major>.<minor>.0-<beta|rc>.<N> with tsrs's own counter N, so TypeScript
// 7.1.1-rc gives 7.1.0-rc.1, then 7.1.0-rc.2 (TypeScript numbers its RCs X.Y.1-rc and its first stable X.Y.2). On a
// stable pin the first release of that minor is X.Y.0, and each later one bumps the patch, for a tsrs fix and a
// TypeScript patch alike: TypeScript 7.1.2 gives 7.1.0, then 7.1.1; TypeScript 7.1.3 then gives 7.1.2. A nightly pin
// has no release number. The exact pin stays in npm metadata and `tsrs --version`.
function channel(typescriptVersion) {
    const label = parseVersion(typescriptVersion).prerelease[0];
    if (label === undefined || label === "beta" || label === "rc") return label;
    if (label === "dev") {
        throw new Error(`TypeScript ${typescriptVersion} is a nightly, which has no tsrs release number; `
            + "pin a TypeScript beta, RC or stable release first");
    }
    throw new Error(`Unsupported TypeScript prerelease channel in ${typescriptVersion}`);
}

const isCounter = (identifier, rest) => /^[1-9]\d*$/.test(identifier ?? "") && !rest.length;

export function validateReleaseVersion(version, typescriptVersion) {
    const release = parseVersion(version);
    const [major, minor] = parseVersion(typescriptVersion).core;
    const label = channel(typescriptVersion);
    const [releaseLabel, counter, ...rest] = release.prerelease;
    const valid = release.core[0] === major && release.core[1] === minor && (label === undefined
        ? !release.prerelease.length
        : release.core[2] === 0n && releaseLabel === label && isCounter(counter, rest));
    if (!valid) {
        const expected = label === undefined ? `${major}.${minor}.<patch>` : `${major}.${minor}.0-${label}.<N>`;
        throw new Error(`${version} must be ${expected} for TypeScript ${typescriptVersion}`);
    }
}

// The only version allowed after `current` for this TypeScript pin.
export function nextVersion(current, typescriptVersion) {
    const previous = parseVersion(current);
    const [major, minor] = parseVersion(typescriptVersion).core;
    const label = channel(typescriptVersion);
    const sameMinor = previous.core[0] === major && previous.core[1] === minor;
    if (label === undefined) {
        const patch = sameMinor && !previous.prerelease.length ? previous.core[2] + 1n : 0n;
        return `${major}.${minor}.${patch}`;
    }
    const [previousLabel, previousCounter, ...rest] = previous.prerelease;
    const continues = sameMinor && previous.core[2] === 0n && previousLabel === label
        && isCounter(previousCounter, rest);
    return `${major}.${minor}.0-${label}.${continues ? BigInt(previousCounter) + 1n : 1n}`;
}

export function validateNextVersion(current, requested, typescriptVersion) {
    const expected = nextVersion(current, typescriptVersion);
    if (compareVersions(expected, current) <= 0) {
        throw new Error(
            `No release can follow ${current} on TypeScript ${typescriptVersion}: ${expected} would sort before it`,
        );
    }
    validateReleaseVersion(requested, typescriptVersion);
    if (requested !== expected) throw new Error(`Expected ${expected} after ${current} for TypeScript ${typescriptVersion}`);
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
