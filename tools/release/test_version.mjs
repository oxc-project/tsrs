import test from "node:test";
import assert from "node:assert/strict";
import { compareVersions, nextVersion, validateNextVersion, validateReleaseVersion } from "./version.mjs";

const nightly = "7.1.0-dev.20261117.1";

test("each release follows the TypeScript pin and sorts after the one before it", () => {
    const timeline = [
        // Nightlies after the 7.1 beta continue from the last 7.1.0-beta.tsrsN release.
        [nightly, "7.1.0-dev.1"],
        ["7.1.0-dev.20261202.1", "7.1.0-dev.2"],
        ["7.1.0-rc", "7.1.0-rc.1"],
        ["7.1.0-rc", "7.1.0-rc.2"],
        ["7.1.0", "7.1.0"],
        ["7.1.0", "7.1.1"],
        ["7.1.1", "7.1.2"],
        // Nightlies before the 7.2 beta are alpha so the beta still sorts after them.
        ["7.2.0-dev.20270110.1", "7.2.0-alpha.1"],
        ["7.2.0-dev.20270117.1", "7.2.0-alpha.2"],
        ["7.2.0-beta", "7.2.0-beta.1"],
        ["7.2.0-dev.20270201.1", "7.2.0-dev.1"],
        ["7.2.1-rc", "7.2.1-rc.1"],
        ["7.2.2", "7.2.1"],
        // A stable pin on a new minor without tsrs prereleases starts at .0.
        ["7.3.0", "7.3.0"],
    ];
    let current = "7.1.0-beta.tsrs9";
    for (const [pin, expected] of timeline) {
        assert.equal(nextVersion(current, pin), expected, `after ${current} on TypeScript ${pin}`);
        validateNextVersion(current, expected, pin);
        assert.equal(compareVersions(expected, current), 1, `${expected} sorts after ${current}`);
        current = expected;
    }
});

test("release prep rejects any other next version", () => {
    assert.throws(() => validateNextVersion("7.1.0-dev.1", "7.1.0-dev.3", nightly), /Expected 7\.1\.0-dev\.2/);
    assert.throws(() => validateNextVersion("7.1.0-beta.tsrs9", "7.1.0-alpha.1", nightly), /Expected 7\.1\.0-dev\.1/);
    assert.throws(() => validateNextVersion("7.1.0-beta.tsrs9", "7.1.0-tsrs.10", nightly), /must be 7\.1\.0-alpha\|dev\.<N>/);
    assert.throws(() => validateNextVersion("7.1.0-rc.1", "7.1.0-dev.1", nightly), /must be newer than 7\.1\.0-rc\.1/);
    assert.throws(() => validateNextVersion("7.1.1", "7.1.1", "7.1.0"), /Expected 7\.1\.2/);
});

test("published versions must match the pinned TypeScript version and channel", () => {
    for (const version of ["7.1.0-beta.tsrs10", "7.1.0-alpha.20261117.1.tsrs1", "7.1.0-dev.0", "7.1.0-dev.1.1", "7.2.0-dev.1", "7.1.0"]) {
        assert.throws(() => validateReleaseVersion(version, nightly), /must be 7\.1\.0-alpha\|dev\.<N>/, version);
    }
    assert.throws(() => validateReleaseVersion("7.1.0-dev.01", nightly), /Invalid release version/);
    assert.throws(() => validateReleaseVersion("7.1.0-rc.1", "7.1.0"), /must be 7\.1\.<patch>/);
    assert.throws(() => validateReleaseVersion("7.2.0", "7.1.1"), /must be 7\.1\.<patch>/);
    validateReleaseVersion("7.1.4", "7.1.1");
});
