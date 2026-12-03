// Node modules are passed in, as to getExePath.js, so that this file can be loaded in any environment.
/** @typedef {{ fs: typeof import("node:fs"); childProcess: typeof import("node:child_process"); }} PlatformModules */

// The NAPI-RS loader used by Oxc probes ldd, then Node's report, then a child process. Unknown hosts default to GNU.
/** @param {PlatformModules} modules */
function isMusl({ fs, childProcess }) {
    try {
        return fs.readFileSync("/usr/bin/ldd", "utf8").includes("musl");
    }
    catch {
        // ldd is not always installed at /usr/bin/ldd.
    }

    if (typeof process.report?.getReport === "function") {
        const excludeNetwork = process.report.excludeNetwork;
        try {
            process.report.excludeNetwork = true;
            const report = process.report.getReport();
            if (report?.header?.glibcVersionRuntime) return false;
            if (report?.sharedObjects?.some(file => file.includes("libc.musl-") || file.includes("ld-musl-"))) return true;
        }
        catch {
            // A disabled report or one with no libc evidence leaves the final ldd probe.
        }
        finally {
            process.report.excludeNetwork = excludeNetwork;
        }
    }

    try {
        return childProcess.execFileSync("ldd", ["--version"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).includes("musl");
    }
    catch (error) {
        // musl's ldd can print its version to stderr and exit nonzero.
        return `${error.stdout ?? ""}${error.stderr ?? ""}`.includes("musl");
    }
}

/** @param {PlatformModules} modules */
export function getPlatformPackageName(modules, os = process.platform, cpu = process.arch) {
    const suffix = os === "linux" ? (isMusl(modules) ? "-musl" : "-gnu") : "";
    return `@tsrs/${os}-${cpu}${suffix}`;
}
