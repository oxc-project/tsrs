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
    const pkg = JSON.parse(fs.readFileSync(path.join(__dirname, "..", "package.json"), "utf8"));
    const platformPackagePrefix = "@tsrs/";
    const require = module.createRequire(import.meta.url);
    const platformPackageName = getPlatformPackageName({ fs, childProcess: require("node:child_process") });
    const exeName = process.platform === "win32" ? "tsrs.exe" : "tsrs";

    let packageDir;
    try {
        packageDir = path.dirname(require.resolve(`${platformPackageName}/package.json`));
    }
    catch {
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

    let exe = path.join(packageDir, exeName);
    if (process.platform === "win32" && exe.length >= 248) {
        exe = "\\\\?\\" + exe;
    }
    if (!fs.existsSync(exe)) {
        throw new Error(`${platformPackageName} is installed at ${packageDir} but has no ${exeName}.`);
    }
    return exe;
}
