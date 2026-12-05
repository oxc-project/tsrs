import test from "node:test";
import assert from "node:assert/strict";
import { compareVersions, nextVersion, validateNextVersion, validateReleaseVersion } from "./version.mjs";

const nightly = "7.1.0-dev.20261202.1";

function walk(current, timeline) {
    for (const [pin, expected] of timeline) {
        assert.equal(nextVersion(current, pin), expected, `after ${current} on TypeScript ${pin}`);
        validateNextVersion(current, expected, pin);
        assert.equal(compareVersions(expected, current), 1, `${expected} sorts after ${current}`);
        current = expected;
    }
}

test("releases follow the agreed table, with TypeScript's RC X.Y.1-rc and first stable X.Y.2", () => {
    walk("7.1.0-beta.tsrs9", [
        ["7.1.1-rc", "7.1.0-rc.1"],
        ["7.1.1-rc", "7.1.0-rc.2"],
        ["7.1.2", "7.1.0"],
        ["7.1.2", "7.1.1"],
        ["7.1.3", "7.1.2"],
        ["7.2.0-beta", "7.2.0-beta.1"],
        ["7.2.0-beta", "7.2.0-beta.2"],
        ["7.2.1-rc", "7.2.0-rc.1"],
        ["7.2.2", "7.2.0"],
        // A minor that tsrs never released as a prerelease still starts at .0.
        ["7.3.2", "7.3.0"],
    ]);
});

test("fixes for an older minor keep counting its patch", () => {
    walk("7.1.2", [
        ["7.1.3", "7.1.3"],
        ["7.1.3", "7.1.4"],
    ]);
});

test("release prep refuses a TypeScript nightly pin", () => {
    assert.throws(() => nextVersion("7.1.0-beta.tsrs9", nightly), /is a nightly.*pin a TypeScript beta, RC or stable release first/);
    assert.throws(() => validateNextVersion("7.1.0-beta.tsrs9", "7.1.0-dev.1", nightly), /is a nightly/);
    assert.throws(() => validateNextVersion("7.1.0-beta.tsrs9", "7.1.0-alpha.1", nightly), /is a nightly/);
    assert.throws(() => validateReleaseVersion("7.1.0-beta.tsrs9", nightly), /is a nightly/);
    assert.throws(() => nextVersion("7.1.0", "7.1.0-insiders.20261201"), /Unsupported TypeScript prerelease channel/);
});

test("release prep rejects any other next version", () => {
    assert.throws(() => validateNextVersion("7.1.0-beta.tsrs9", "7.1.1-rc.1", "7.1.1-rc"), /must be 7\.1\.0-rc\.<N>/);
    assert.throws(() => validateNextVersion("7.1.0-rc.1", "7.1.0-rc.3", "7.1.1-rc"), /Expected 7\.1\.0-rc\.2/);
    assert.throws(() => validateNextVersion("7.1.0-rc.2", "7.1.2", "7.1.2"), /Expected 7\.1\.0 /);
    assert.throws(() => validateNextVersion("7.1.1", "7.1.3", "7.1.3"), /Expected 7\.1\.2 /);
    // `tsrs10` would sort before `tsrs9`, and `beta.1` sorts before both.
    assert.throws(() => validateNextVersion("7.1.0-beta.tsrs9", "7.1.0-beta.1", "7.1.0-beta"), /No release can follow 7\.1\.0-beta\.tsrs9/);
});

test("published versions must match the pinned TypeScript minor and channel", () => {
    for (const version of ["7.1.1-rc.1", "7.1.0-rc", "7.1.0-rc.0", "7.1.0-rc.1.1", "7.1.0-beta.1", "7.2.0-rc.1", "7.1.0"]) {
        assert.throws(() => validateReleaseVersion(version, "7.1.1-rc"), /must be 7\.1\.0-rc\.<N> for TypeScript 7\.1\.1-rc/, version);
    }
    assert.throws(() => validateReleaseVersion("7.1.0-rc.01", "7.1.1-rc"), /Invalid release version/);
    assert.throws(() => validateReleaseVersion("7.1.0-rc.1", "7.1.2"), /must be 7\.1\.<patch>/);
    assert.throws(() => validateReleaseVersion("7.2.0", "7.1.3"), /must be 7\.1\.<patch>/);
    validateReleaseVersion("7.1.4", "7.1.3");
    validateReleaseVersion("7.2.0-beta.3", "7.2.0-beta");
});
