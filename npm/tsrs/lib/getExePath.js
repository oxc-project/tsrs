import { getPlatformPackageName } from "./platform.js";

// Node modules are passed in rather than imported so that this file can be loaded in any environment (upstream
// lib/getExePath.js since 0b0aeb31e); callers choose how to obtain them.
/** @typedef {import("./getExePath.d.ts").NodeModules} NodeModules */

// The native binary ships in a per-platform optional dependency, with GNU/musl suffixes on Linux as in Oxc.
/** @param {NodeModules} modules */
export default function getExePath({ fs, module, path, url }) {
    const override = process.env.TSRS_BINARY;
    if (override) {
        if (!fs.existsSync(override)) {
            throw new Error(`TSRS_BINARY is set to ${override}, which does not exist.`);
        }
        return override;
    }

    const __dirname = path.dirname(url.fileURLToPath(import.meta.url));
    const tsPackageJsonPath = path.join(__dirname, "..", "package.json");
    const pkg = JSON.parse(fs.readFileSync(tsPackageJsonPath, "utf8"));
    const platformPackagePrefix = "@tsrs/";
    const require = module.createRequire(import.meta.url);
    const platformPackageName = getPlatformPackageName({ fs, childProcess: require("node:child_process") });
    const exeName = process.platform === "win32" ? "tsrs.exe" : "tsrs";

    const normalizeWinPath = p => p.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/, "");

    function resolvePlatformPackageJson(fromPackageJsonPath, name) {
        if (process.versions.pnp) {
            if (typeof import.meta.resolve === "undefined") {
                const require = module.createRequire(import.meta.url);
                return require.resolve(name + "/package.json");
            }
            return url.fileURLToPath(import.meta.resolve(name + "/package.json"));
        }

        const tsDir = path.dirname(fromPackageJsonPath);
        let realTsDir = tsDir;
        try {
            realTsDir = fs.realpathSync(tsDir);
        }
        catch {}
        const searchDirs = realTsDir !== tsDir ? [realTsDir, tsDir] : [tsDir];
        const isWin32 = process.platform === "win32";

        for (const startDir of searchDirs) {
            const normalizedStartDir = isWin32 ? normalizeWinPath(startDir) : startDir;
            for (let dir = startDir, prev; dir !== prev; prev = dir, dir = path.dirname(dir)) {
                if (path.basename(dir).toLowerCase() === "node_modules") continue;
                let isRoot = false;
                if (isWin32) {
                    const normalizedDir = normalizeWinPath(dir);
                    if (path.dirname(normalizedDir) === normalizedDir) {
                        isRoot = true;
                        const rootNodeModules = path.join(normalizedDir, "node_modules");
                        const tsRel = path.relative(rootNodeModules, normalizedStartDir);
                        if (tsRel.startsWith("..") || path.isAbsolute(tsRel)) {
                            break;
                        }
                    }
                }
                const candidate = path.join(dir, "node_modules", name, "package.json");
                if (fs.existsSync(candidate)) {
                    return candidate;
                }
                if (isRoot) break;
            }
        }
    }

    let packageJsonPath;
    try {
        packageJsonPath = resolvePlatformPackageJson(tsPackageJsonPath, platformPackageName);
    }
    catch {}
    if (!packageJsonPath) {
        const supported = Object.keys(pkg.optionalDependencies ?? {});
        const isSupported = supported.includes(platformPackageName);
        throw new Error(
            [
                `Cannot find the optional dependency ${platformPackageName}, which contains the tsrs binary for ${platformPackageName.slice(platformPackagePrefix.length)}.`,
                isSupported
                    ? `It is listed in ${pkg.name}'s optionalDependencies but was not installed. Common causes: installing with --no-optional / --omit=optional, ` +
                        `a lockfile or node_modules created on another platform, or pnpm \`supportedArchitectures\` excluding this platform. Reinstall to fix.`
                    : `This platform is not supported. Supported: ${supported.map(n => n.slice(platformPackagePrefix.length)).join(", ")}.`,
                `To use a locally built binary instead, set TSRS_BINARY=/path/to/${exeName}.`,
            ].join("\n"),
        );
    }

    const packageDir = path.dirname(packageJsonPath);
    let exe = path.join(packageDir, exeName);
    if (process.platform === "win32" && exe.length >= 248) {
        exe = "\\\\?\\" + exe;
    }
    if (!fs.existsSync(exe)) {
        throw new Error(`${platformPackageName} is installed at ${packageDir} but has no ${exeName}.`);
    }
    if (platformPackageName && process.platform !== "win32") {
        const tsDir = path.dirname(tsPackageJsonPath);
        const tsUid = fs.statSync(tsPackageJsonPath).uid;
        const euid = process.geteuid?.();
        const isTrustedUid = uid => uid === 0 || uid === tsUid || uid === euid;
        const checkOwnedBelowCommonAncestor = (targetPath, basePath) => {
            let common = basePath;
            while (true) {
                const rel = path.relative(common, targetPath);
                if (!rel.startsWith("..") && !path.isAbsolute(rel)) break;
                const parent = path.dirname(common);
                if (parent === common) break;
                common = parent;
            }
            for (let cur = targetPath; cur !== common; cur = path.dirname(cur)) {
                const stat = fs.lstatSync(cur);
                if (!isTrustedUid(stat.uid)) {
                    throw new Error("Refusing to load " + platformPackageName + " owned by a different user: " + cur);
                }
                const parent = path.dirname(cur);
                if (parent === cur) break;
            }
        };
        const realExe = fs.realpathSync(exe);
        const realTsDir = fs.realpathSync(tsDir);
        checkOwnedBelowCommonAncestor(realExe, realTsDir);
        if (exe !== realExe) {
            checkOwnedBelowCommonAncestor(exe, realTsDir);
        }
        exe = realExe;
    }

    return exe;
}
